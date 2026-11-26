use std::{
    future::Future,
    pin::Pin,
    sync::atomic::{AtomicU8, Ordering},
    task::{Context, Poll},
};

use futures::task::AtomicWaker;

#[repr(u8)]
enum ChannelState {
    Open = 0,
    Finished = 1,
    Closed = 2,
}

#[derive(Default)]
pub struct WakerFlag {
    waker: AtomicWaker,
    state: AtomicU8,
}

impl WakerFlag {
    pub fn is_set(&self) -> bool {
        self.state.load(Ordering::Acquire) != ChannelState::Open as u8
    }

    pub fn close(&self) {
        self.set_and_wake(ChannelState::Closed);
    }

    pub fn finish(&self) -> bool {
        self.set_and_wake(ChannelState::Finished)
    }

    fn set_and_wake(&self, state: ChannelState) -> bool {
        let state = state as u8;
        match self.state.compare_exchange(
            ChannelState::Open as u8,
            state,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => {
                self.waker.wake();
                true
            }
            Err(current) => current == state,
        }
    }
}

// We've got this behind ref
impl Future for &WakerFlag {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if self.is_set() {
            return Poll::Ready(());
        }

        self.waker.register(cx.waker());

        if self.is_set() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}
