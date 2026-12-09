//! Linux zbus runtime backed by Compio workers and their shared blocking pool.

mod socket;
mod task;

use std::sync::Arc;
use std::{
    future::Future,
    io,
    net::SocketAddr,
    num::NonZeroUsize,
    path::Path,
    pin::Pin,
    process::{Command, ExitStatus, Stdio},
    time::Duration,
};

use compio::dispatcher::Dispatcher;
use futures_channel::oneshot;
use futures_util::{FutureExt, future::Shared};
use zbus::runtime::{IoSource, traits::Runtime};

type Pending<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// Pass this runtime to `zbus::connection::Builder::runtime` before connecting.
#[derive(Debug, Clone)]
pub struct CompioRuntime {
    dispatcher: Arc<Dispatcher>,
    stop: Shared<oneshot::Receiver<()>>,
}

/// Keep this owner outside the connection. Drop it to cancel runtime tasks,
/// including detached tasks that still hold a connection.
#[must_use]
pub struct RuntimeOwner {
    _stop: oneshot::Sender<()>,
}

impl CompioRuntime {
    pub fn new(workers: NonZeroUsize) -> io::Result<(Self, RuntimeOwner)> {
        let (stop, stopped) = oneshot::channel();
        Ok((
            Self {
                dispatcher: Arc::new(Dispatcher::builder().worker_threads(workers).build()?),
                stop: stopped.shared(),
            },
            RuntimeOwner { _stop: stop },
        ))
    }
}

impl Runtime for CompioRuntime {
    type RegisteredIoSource = socket::Registration;
    type Sleep = Pending<()>;
    type Task<T: Send + 'static> = task::Task<T>;

    fn spawn_blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Pending<T> {
        task::blocking(&self.dispatcher, work)
    }

    fn spawn<T: Send + 'static>(
        &self,
        _name: &str,
        future: impl Future<Output = T> + Send + 'static,
    ) -> Self::Task<T> {
        task::scoped(&self.dispatcher, future, self.stop.clone())
    }

    fn sleep(&self, duration: Duration) -> Self::Sleep {
        let timer = task::local(&self.dispatcher, move || compio::time::sleep(duration));
        Box::pin(async move { timer.await.expect("Compio timer worker stopped") })
    }

    fn register_io_source(&self, source: IoSource) -> io::Result<Self::RegisteredIoSource> {
        socket::register(source, Arc::clone(&self.dispatcher))
    }

    async fn connect_tcp(&self, address: SocketAddr) -> io::Result<IoSource> {
        task::local(&self.dispatcher, move || socket::tcp(address)).await?
    }

    async fn connect_unix(&self, path: &Path) -> io::Result<IoSource> {
        let path = path.to_owned();
        task::local(&self.dispatcher, move || socket::unix(path)).await?
    }

    fn spawn_process(
        &self,
        mut command: Command,
        stdin: Stdio,
        stdout: Stdio,
        stderr: Stdio,
    ) -> io::Result<Pending<io::Result<ExitStatus>>> {
        let mut child = command.stdin(stdin).stdout(stdout).stderr(stderr).spawn()?;
        Ok(self.spawn_blocking(move || child.wait()))
    }
}
