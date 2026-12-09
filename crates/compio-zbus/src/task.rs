use std::{
    future::Future,
    io,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
    time::Duration,
};

use compio::dispatcher::Dispatcher;
use futures_channel::oneshot::Receiver;
use futures_util::future::{AbortHandle, Abortable, Aborted};
use zbus::runtime::traits::TaskHandle;

/// A Compio task. Dropping its handle cancels it unless it was detached.
#[must_use = "dropping a task cancels it; call detach to keep it running"]
#[derive(Debug)]
pub struct Task<T> {
    result: Option<Receiver<Result<T, Aborted>>>,
    cancel: Option<AbortHandle>,
}

impl<T> Future for Task<T> {
    type Output = io::Result<T>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Some(rx) = &mut self.result else {
            return Poll::Ready(Err(io::Error::other("Compio dispatcher is closed")));
        };
        let result = match ready!(Pin::new(rx).poll(cx)) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(_)) => Err(io::ErrorKind::Interrupted.into()),
            Err(_) => Err(io::Error::other(
                "Compio task stopped before returning a value",
            )),
        };
        self.cancel = None;
        Poll::Ready(result)
    }
}

impl<T: Send + 'static> TaskHandle<T> for Task<T> {
    fn detach(mut self) {
        self.cancel = None;
    }
}

impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.abort();
        }
    }
}

pub(crate) fn local<T, F>(
    dispatcher: &Dispatcher,
    factory: impl FnOnce() -> F + Send + 'static,
) -> Task<T>
where
    T: Send + 'static,
    F: Future<Output = T> + 'static,
{
    let (cancel, registration) = AbortHandle::new_pair();
    let result =
        dispatcher.dispatch(move || Abortable::new(async move { factory().await }, registration));
    Task {
        result: result.ok(),
        cancel: Some(cancel),
    }
}

pub(crate) fn scoped<T: Send + 'static>(
    dispatcher: &Dispatcher,
    future: impl Future<Output = T> + Send + 'static,
    stop: impl Future + Send + 'static,
) -> Task<T> {
    use futures_util::future::{Either, select};
    let (cancel, registration) = AbortHandle::new_pair();
    let result = dispatcher.dispatch(move || async move {
        let work = Abortable::new(future, registration);
        futures_util::pin_mut!(work, stop);
        match select(stop, work).await {
            Either::Left(_) => Err(Aborted),
            Either::Right((value, _)) => value,
        }
    });
    Task {
        result: result.ok(),
        cancel: Some(cancel),
    }
}

#[cfg(test)]
pub(crate) fn spawn<T: Send + 'static>(
    dispatcher: &Dispatcher,
    future: impl Future<Output = T> + Send + 'static,
) -> Task<T> {
    local(dispatcher, move || future)
}

pub(crate) fn blocking<T: Send + 'static>(
    dispatcher: &Arc<Dispatcher>,
    work: impl FnOnce() -> T + Send + 'static,
) -> Pin<Box<dyn Future<Output = T> + Send + 'static>> {
    let result = match dispatcher.dispatch_blocking(move || catch_unwind(AssertUnwindSafe(work))) {
        Ok(rx) => rx,
        Err(rejected) => {
            // The pool has no queue. Wait on a Compio timer between attempts so
            // neither the caller nor a dispatcher thread waits for a free worker.
            let pool = Arc::clone(dispatcher);
            dispatcher
                .dispatch(move || async move {
                    let mut work = rejected.into_inner();
                    loop {
                        compio::time::sleep(Duration::from_millis(10)).await;
                        match pool.dispatch_blocking(work) {
                            Ok(rx) => break rx.await.expect("Compio lost a blocking job"),
                            Err(rejected) => work = rejected.into_inner(),
                        }
                    }
                })
                .expect("Compio dispatcher closed while scheduling a blocking job")
        }
    };
    Box::pin(async move {
        result
            .await
            .expect("Compio lost a blocking job")
            .unwrap_or_else(|panic| resume_unwind(panic))
    })
}

#[cfg(test)]
mod tests {
    use std::{future::pending, num::NonZeroUsize, rc::Rc, sync::mpsc, thread};

    use compio::{driver::ProactorBuilder, runtime::Runtime};
    use futures_channel::oneshot;

    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(5);

    fn dispatcher() -> Arc<Dispatcher> {
        let mut driver = ProactorBuilder::new();
        driver.thread_pool_limit(1);
        Arc::new(
            Dispatcher::builder()
                .worker_threads(NonZeroUsize::MIN)
                .proactor_builder(driver)
                .build()
                .unwrap(),
        )
    }

    #[test]
    fn worker_local_future_returns_its_value() {
        let dispatcher = dispatcher();
        let task = local(&dispatcher, || async {
            let value = Rc::new(42);
            compio::time::sleep(Duration::from_millis(1)).await;
            *value
        });
        assert_eq!(Runtime::new().unwrap().block_on(task).unwrap(), 42);
    }

    #[test]
    fn dropping_the_handle_drops_the_pending_future() {
        let dispatcher = dispatcher();
        let (started, running) = mpsc::channel();
        let (guard, dropped) = mpsc::channel::<()>();
        let task = spawn(&dispatcher, async move {
            started.send(()).unwrap();
            pending::<()>().await;
            drop(guard);
        });
        running.recv_timeout(TIMEOUT).unwrap();
        drop(task);
        assert_eq!(
            dropped.recv_timeout(TIMEOUT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn detached_task_finishes_without_its_handle() {
        let dispatcher = dispatcher();
        let (release, gate) = oneshot::channel();
        let (finished, result) = mpsc::channel();
        spawn(&dispatcher, async move {
            finished.send(gate.await.unwrap()).unwrap();
        })
        .detach();
        release.send(42).unwrap();
        assert_eq!(result.recv_timeout(TIMEOUT).unwrap(), 42);
    }

    #[test]
    fn full_pool_runs_dropped_blocking_work_off_the_event_loop() {
        let dispatcher = dispatcher();
        let (started, running) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let first = blocking(&dispatcher, move || {
            started.send(()).unwrap();
            gate.recv_timeout(TIMEOUT).unwrap()
        });
        running.recv_timeout(TIMEOUT).unwrap();

        let (finished, result) = mpsc::channel();
        drop(blocking(&dispatcher, move || {
            finished.send(thread::current().id()).unwrap()
        }));
        let (mark, marked) = mpsc::channel();
        spawn(&dispatcher, async move {
            mark.send(thread::current().id()).unwrap()
        })
        .detach();
        let event_loop = marked.recv_timeout(TIMEOUT).unwrap();
        release.send(42).unwrap();
        assert_eq!(Runtime::new().unwrap().block_on(first), 42);
        assert_ne!(result.recv_timeout(TIMEOUT).unwrap(), event_loop);
    }
}
