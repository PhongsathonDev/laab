//! Bridge between `laab-core`'s Tokio runtime and GPUI's foreground executor.

use std::future::Future;
use std::sync::Arc;

use anyhow::{Context, Result};
use gpui::{AsyncApp, WeakEntity};
use laab_core::events::CoreEvent;
use tokio::runtime::{Builder, Runtime};
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;

/// Owns a multi-threaded Tokio runtime for `laab-core` async tasks and forwards
/// `CoreEvent` notifications onto GPUI's executor thread.
#[derive(Clone)]
pub struct TokioBridge {
    runtime: Arc<Runtime>,
}

impl TokioBridge {
    /// Creates a new multi-threaded Tokio runtime dedicated to `laab-core`.
    pub fn new() -> Result<Self> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("laab-tokio")
            .enable_all()
            .build()
            .context("failed to start Tokio runtime for laab-core")?;
        Ok(Self {
            runtime: Arc::new(runtime),
        })
    }

    /// Runs a future on the Tokio runtime and returns its `JoinHandle`.
    pub fn spawn<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.runtime.spawn(future)
    }

    /// Enters the Tokio runtime handle context for synchronous code that calls
    /// Tokio APIs (e.g. constructing channels or spawning background tasks).
    pub fn handle(&self) -> tokio::runtime::Handle {
        self.runtime.handle().clone()
    }

    /// Subscribes a GPUI entity to `laab-core`'s broadcast event channel.
    ///
    /// Events are bridged through an unbounded channel so the Tokio receiver
    /// never blocks, and each event is delivered on GPUI's foreground thread.
    pub fn bridge_events<T, F>(
        &self,
        mut rx: tokio::sync::broadcast::Receiver<CoreEvent>,
        entity: WeakEntity<T>,
        cx: &mut AsyncApp,
        mut on_event: F,
    ) where
        T: 'static,
        F: FnMut(&mut T, CoreEvent, &mut gpui::Context<T>) + 'static,
    {
        let (tx, mut local_rx) = tokio::sync::mpsc::unbounded_channel::<CoreEvent>();

        self.runtime.spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        if tx.send(event).is_err() {
                            break;
                        }
                    }
                    Err(RecvError::Lagged(skipped)) => {
                        tracing::warn!("CoreEvent broadcast lagged; skipped {skipped} events");
                        if tx.send(CoreEvent::ChatsChanged).is_err() {
                            break;
                        }
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        });

        let cx = cx.clone();
        cx.spawn(async move |cx| {
            while let Some(event) = local_rx.recv().await {
                let alive = entity
                    .update(cx, |state, cx| {
                        on_event(state, event, cx);
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }
}
