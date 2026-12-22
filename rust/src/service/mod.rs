// Copyright (c) 2026 arumes31
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

//! internal/service.
use std::{
    future::Future,
    sync::atomic::{AtomicUsize, Ordering},
};
use tokio::sync::Notify;

pub mod audit;
pub mod gamification;
pub mod llm;
pub mod mail;
pub mod photos;

static PENDING_COUNT: AtomicUsize = AtomicUsize::new(0);
static PENDING_DONE: Notify = Notify::const_new();

struct PendingGuard;
impl Drop for PendingGuard {
    fn drop(&mut self) {
        if PENDING_COUNT.fetch_sub(1, Ordering::AcqRel) == 1 {
            PENDING_DONE.notify_waiters();
        }
    }
}

/// Spawns a short-lived background task (audit/mail) tracked for graceful shutdown.
pub fn spawn_tracked<F: Future<Output = ()> + Send + 'static>(fut: F) {
    PENDING_COUNT.fetch_add(1, Ordering::AcqRel);
    tokio::spawn(async move {
        let _guard = PendingGuard;
        fut.await;
    });
}

/// Waits until all tracked audit/mail tasks complete or `until` expires.
pub async fn drain_pending(until: tokio::time::Instant) -> bool {
    let wait_all = async {
        loop {
            let notified = PENDING_DONE.notified();
            if PENDING_COUNT.load(Ordering::Acquire) == 0 {
                return;
            }
            notified.await;
        }
    };
    tokio::time::timeout_at(until, wait_all).await.is_ok()
}
