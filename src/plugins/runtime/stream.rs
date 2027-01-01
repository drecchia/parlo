//! Bytes that flow between a guest and the host, at the pace of who reads.

use std::pin::Pin;
use std::task::{Context, Poll};

use futures_util::StreamExt as _;
use tokio::sync::mpsc;
use wasmtime::component::{
    Access, Accessor, Destination, Source, StreamConsumer, StreamProducer, StreamReader,
    StreamResult, VecBuffer,
};
use wasmtime::{Result, StoreContextMut};

use super::Flow;
use super::limiter::{Budget, Held};
use super::link::{Ctx, Flowing};

/// The most that is copied at once.
const PIECE: usize = 32 << 10;
/// Pieces that wait for the host.
const WAITING: usize = 2;
/// What one direction holds of the instance's memory.
pub(super) const ROOM: usize = PIECE * (WAITING + 1);

/// The end a guest reads.
pub(super) fn given(
    store: &Accessor<Ctx>,
    open: std::result::Result<Flowing, String>,
) -> Result<std::result::Result<StreamReader<u8>, String>> {
    let open = match open {
        Ok(open) => open,
        Err(error) => return Ok(Err(error)),
    };
    store
        .with(|mut access| StreamReader::new(&mut access, Out(open)))
        .map(Ok)
}

struct Out(Flowing);

impl StreamProducer<Ctx> for Out {
    type Item = u8;
    type Buffer = VecBuffer<u8>;

    fn poll_produce<'a>(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<'a, Ctx>,
        mut destination: Destination<'a, u8, VecBuffer<u8>>,
        finish: bool,
    ) -> Poll<Result<StreamResult>> {
        if destination.remaining(&mut store)? == Some(0) {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        loop {
            return match self.0.bytes.poll_next_unpin(cx) {
                Poll::Ready(Some(piece)) if piece.is_empty() => continue,
                Poll::Ready(Some(piece)) => {
                    destination.set_buffer(piece.into());
                    Poll::Ready(Ok(StreamResult::Completed))
                }
                Poll::Ready(None) => Poll::Ready(Ok(StreamResult::Dropped)),
                Poll::Pending if finish => Poll::Ready(Ok(StreamResult::Cancelled)),
                Poll::Pending => Poll::Pending,
            };
        }
    }
}

/// What a guest writes, as the host reads it.
pub(super) fn taken(
    access: &mut Access<'_, Ctx>,
    mut bytes: StreamReader<u8>,
    budget: &Budget,
) -> Result<std::result::Result<Flow, ()>> {
    let Ok(held) = budget.hold(ROOM) else {
        bytes.close(access)?;
        return Ok(Err(()));
    };
    let (body, mut waiting) = mpsc::channel(WAITING);
    let sink = In {
        body: tokio_util::sync::PollSender::new(body),
        _held: held,
    };
    bytes.pipe(access, sink)?;
    let flow = futures_util::stream::poll_fn(move |cx| waiting.poll_recv(cx));
    Ok(Ok(Box::pin(flow)))
}

struct In {
    body: tokio_util::sync::PollSender<Vec<u8>>,
    _held: Held,
}

impl StreamConsumer<Ctx> for In {
    type Item = u8;

    fn poll_consume(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        store: StoreContextMut<Ctx>,
        source: Source<'_, u8>,
        finish: bool,
    ) -> Poll<Result<StreamResult>> {
        match self.body.poll_reserve(cx) {
            Poll::Pending if finish => return Poll::Ready(Ok(StreamResult::Cancelled)),
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(_)) => return Poll::Ready(Ok(StreamResult::Dropped)),
            Poll::Ready(Ok(())) => {}
        }
        let mut source = source.as_direct(store);
        let bytes = source.remaining()?;
        let piece = bytes[..bytes.len().min(PIECE)].to_vec();
        if piece.is_empty() {
            self.body.abort_send();
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        source.mark_read(piece.len());
        let sent = self.body.send_item(piece).is_ok();
        Poll::Ready(Ok(match sent {
            true => StreamResult::Completed,
            false => StreamResult::Dropped,
        }))
    }
}
