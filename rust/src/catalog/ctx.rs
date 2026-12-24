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

//! A small stand-in for Go's context.Context: cancellation (with a cause) plus an
//! optional deadline. Work checks it cooperatively, like Go code checks ctx.Err().
use super::{Error, Kind, Result};
use std::future::Future;
use std::sync::{Arc, Mutex};
use tokio::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Default)]
pub struct Ctx {
    token: CancellationToken,
    deadline: Option<Instant>,
    cause: Arc<Mutex<Option<Error>>>,
}

impl Ctx {
    pub fn background() -> Ctx {
        Ctx::default()
    }

    pub fn from_token(token: CancellationToken) -> Ctx {
        Ctx { token, ..Ctx::default() }
    }

    /// context.WithCancelCause: a child cancelled with `cancel(cause)` or by the parent.
    pub fn with_cancel(&self) -> Ctx {
        Ctx { token: self.token.child_token(), deadline: self.deadline, cause: Arc::new(Mutex::new(None)) }
    }

    /// context.WithTimeout
    pub fn with_timeout(&self, d: Duration) -> Ctx {
        let at = Instant::now() + d;
        let mut c = self.with_cancel();
        c.deadline = Some(self.deadline.map_or(at, |p| p.min(at)));
        c
    }

    /// context.WithoutCancel(parent) + WithTimeout(d)
    pub fn detached_timeout(d: Duration) -> Ctx {
        Ctx::background().with_timeout(d)
    }

    pub fn cancel(&self, cause: Option<Error>) {
        if let Some(c) = cause {
            let mut g = self.cause.lock().unwrap();
            if g.is_none() && !self.token.is_cancelled() {
                *g = Some(c);
            }
        }
        self.token.cancel();
    }

    /// ctx.Err()
    pub fn err(&self) -> Option<Error> {
        if self.token.is_cancelled() {
            return Some(Error::bare(Kind::Canceled));
        }
        if self.deadline.is_some_and(|d| Instant::now() >= d) {
            return Some(Error::bare(Kind::DeadlineExceeded));
        }
        None
    }

    /// context.Cause(ctx)
    pub fn cause(&self) -> Option<Error> {
        let e = self.err()?;
        Some(self.cause.lock().unwrap().clone().unwrap_or(e))
    }

    pub fn check(&self) -> Result<()> {
        match self.err() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Resolves when the context ends, with ctx.Err().
    pub async fn done(&self) -> Error {
        match self.deadline {
            Some(d) => tokio::select! {
                _ = self.token.cancelled() => Error::bare(Kind::Canceled),
                _ = tokio::time::sleep_until(d) => Error::bare(Kind::DeadlineExceeded),
            },
            None => {
                self.token.cancelled().await;
                Error::bare(Kind::Canceled)
            }
        }
    }

    /// Runs `fut` until it finishes or the context ends (then ctx.Err()).
    pub async fn run<T, F: Future<Output = T>>(&self, fut: F) -> Result<T> {
        self.check()?;
        tokio::select! {
            biased;
            e = self.done() => Err(e),
            v = fut => Ok(v),
        }
    }

    /// A timer that the context can interrupt (Go: select on timer and ctx.Done()).
    pub async fn sleep(&self, d: Duration) -> Result<()> {
        self.run(tokio::time::sleep(d)).await
    }
}
