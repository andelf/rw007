//! Async ioctl state machine for RW007 driver
//!
//! This module implements the ioctl mechanism for asynchronous command/response
//! communication between Control and Runner.

use core::cell::RefCell;
use core::future::{poll_fn, Future};
use core::task::Poll;

use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::waitqueue::WakerRegistration;

/// Pending ioctl request data
#[derive(Clone, Copy)]
pub struct PendingIoctl {
    /// Buffer pointer for request/response data
    pub buf: *mut [u8],
    /// Request data length
    pub req_len: usize,
}

/// Ioctl state machine states
#[derive(Clone, Copy)]
enum IoctlState {
    /// Request pending, waiting for Runner to process
    Pending(PendingIoctl),
    /// Request sent, waiting for response
    Sent { buf: *mut [u8] },
    /// Response received, operation complete
    Done { resp_len: usize },
}

/// Shared state between Control and Runner
pub struct Shared {
    inner: Mutex<NoopRawMutex, RefCell<SharedInner>>,
}

struct SharedInner {
    ioctl: IoctlState,
    is_init: bool,
    control_waker: WakerRegistration,
    runner_waker: WakerRegistration,
}

impl Shared {
    /// Create a new shared state
    pub const fn new() -> Self {
        Self {
            inner: Mutex::new(RefCell::new(SharedInner {
                ioctl: IoctlState::Done { resp_len: 0 },
                is_init: false,
                control_waker: WakerRegistration::new(),
                runner_waker: WakerRegistration::new(),
            })),
        }
    }

    /// Wait for ioctl operation to complete (used by Control)
    pub fn ioctl_wait_complete(&self) -> impl Future<Output = usize> + '_ {
        poll_fn(|cx| {
            self.inner.lock(|inner| {
                let mut inner = inner.borrow_mut();
                if let IoctlState::Done { resp_len } = inner.ioctl {
                    Poll::Ready(resp_len)
                } else {
                    inner.control_waker.register(cx.waker());
                    Poll::Pending
                }
            })
        })
    }

    /// Wait for pending ioctl request (used by Runner)
    ///
    /// Atomically transitions from Pending to Sent state.
    pub async fn ioctl_wait_pending(&self) -> PendingIoctl {
        poll_fn(|cx| {
            self.inner.lock(|inner| {
                let mut inner = inner.borrow_mut();
                if let IoctlState::Pending(pending) = inner.ioctl {
                    // Atomically transition to Sent state
                    inner.ioctl = IoctlState::Sent { buf: pending.buf };
                    Poll::Ready(pending)
                } else {
                    inner.runner_waker.register(cx.waker());
                    Poll::Pending
                }
            })
        })
        .await
    }

    /// Cancel pending ioctl (used by Control on drop)
    pub fn ioctl_cancel(&self) {
        self.inner.lock(|inner| {
            inner.borrow_mut().ioctl = IoctlState::Done { resp_len: 0 };
        });
    }

    /// Perform an ioctl operation (used by Control)
    ///
    /// Sends a request and waits for response.
    /// Returns the response length.
    ///
    /// # Safety
    /// The caller must ensure that `buf` remains valid until this future completes.
    /// Cancelling this future without proper cleanup will leave the state machine
    /// in an inconsistent state.
    pub async fn ioctl(&self, buf: &mut [u8], req_len: usize) -> usize {
        #[cfg(feature = "defmt")]
        defmt::trace!("ioctl req: {} bytes", req_len);

        // Set pending state and wake runner
        // Note: wake() is called inside lock, but since we use NoopRawMutex (single-threaded),
        // this is safe. The woken task won't run until we yield.
        self.inner.lock(|inner| {
            let mut inner = inner.borrow_mut();
            inner.ioctl = IoctlState::Pending(PendingIoctl { buf, req_len });
            inner.runner_waker.wake();
        });

        // Wait for completion
        self.ioctl_wait_complete().await
    }

    /// Mark ioctl as complete with response data (used by Runner)
    pub fn ioctl_done(&self, response: &[u8]) {
        self.inner.lock(|inner| {
            let mut inner = inner.borrow_mut();
            if let IoctlState::Sent { buf } = inner.ioctl {
                #[cfg(feature = "defmt")]
                defmt::trace!("ioctl resp: {} bytes", response.len());

                // Copy response to buffer
                // Safety: buf is valid while ioctl is in Sent state
                let buf_slice = unsafe { &mut *buf };
                let copy_len = response.len().min(buf_slice.len());
                buf_slice[..copy_len].copy_from_slice(&response[..copy_len]);

                inner.ioctl = IoctlState::Done { resp_len: copy_len };
                inner.control_waker.wake();
            } else {
                #[cfg(feature = "defmt")]
                defmt::warn!("ioctl_done called but no pending ioctl");
            }
        });
    }

    /// Check if there's a pending ioctl (non-blocking)
    pub fn has_pending_ioctl(&self) -> bool {
        self.inner.lock(|inner| {
            matches!(inner.borrow().ioctl, IoctlState::Pending(_))
        })
    }

    // ========== Initialization synchronization ==========

    /// Mark initialization as complete (used by Runner)
    pub fn init_done(&self) {
        self.inner.lock(|inner| {
            let mut inner = inner.borrow_mut();
            inner.is_init = true;
            inner.control_waker.wake();
        });
    }

    /// Wait for initialization to complete (used by Control)
    pub fn init_wait(&self) -> impl Future<Output = ()> + '_ {
        poll_fn(|cx| {
            self.inner.lock(|inner| {
                let mut inner = inner.borrow_mut();
                if inner.is_init {
                    Poll::Ready(())
                } else {
                    inner.control_waker.register(cx.waker());
                    Poll::Pending
                }
            })
        })
    }

    /// Check if initialized (non-blocking)
    pub fn is_init(&self) -> bool {
        self.inner.lock(|inner| inner.borrow().is_init)
    }
}

// Safety: Shared uses Mutex internally for synchronization
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}
