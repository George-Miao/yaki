use std::{
    fmt, io, mem,
    net::SocketAddr,
    os::{fd::OwnedFd, unix::ffi::OsStrExt},
    path::PathBuf,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker, ready},
    time::Duration,
};

use compio::{
    buf::IntoInner,
    dispatcher::Dispatcher,
    driver::op::{Interest as DriverInterest, PollOnce},
    net::TcpStream,
    runtime::submit,
};
use futures_util::task::{ArcWake, waker_ref};
use rustix::{
    io::{Errno, ioctl_fionbio},
    net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with},
};
use smallvec::SmallVec;
use zbus::runtime::{Interest, IoSource, traits::PollIo};

use crate::task::{self, Task};

/// A socket or pipe whose read and write waits run on Compio workers.
/// The I/O itself runs on the thread polling zbus.
pub struct Registration {
    source: IoSource,
    dispatcher: Arc<Dispatcher>,
    read: Mutex<Option<Wait>>,
    write: Mutex<Option<Wait>>,
}

impl fmt::Debug for Registration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Registration")
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

pub(crate) fn register(source: IoSource, dispatcher: Arc<Dispatcher>) -> io::Result<Registration> {
    ioctl_fionbio(&source, true)?;
    Ok(Registration {
        source,
        dispatcher,
        read: Mutex::default(),
        write: Mutex::default(),
    })
}

impl PollIo for Registration {
    fn poll_io<T>(
        &self,
        cx: &mut Context<'_>,
        interest: Interest,
        mut operation: impl FnMut() -> io::Result<T>,
    ) -> Poll<io::Result<T>> {
        let (slot, interest) = match interest {
            Interest::Readable => (&self.read, DriverInterest::Readable),
            Interest::Writable => (&self.write, DriverInterest::Writable),
            _ => return Poll::Ready(Err(io::ErrorKind::Unsupported.into())),
        };
        let mut blocked = false;
        loop {
            {
                let mut slot = slot.lock().unwrap();
                if blocked && slot.is_none() {
                    // The operation owns a clone until the kernel has stopped watching the fd,
                    // even if dropping this registration cancels its worker task.
                    let op = PollOnce::new(self.source.clone(), interest);
                    let task = task::local(&self.dispatcher, move || async move {
                        submit(op).await.0.map(|_| ())
                    });
                    *slot = Some(Wait {
                        task,
                        callers: Arc::default(),
                    });
                }
                if let Some(wait) = slot.as_mut() {
                    let result = ready!(wait.poll(cx));
                    *slot = None;
                    result?;
                }
            }
            match operation() {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => blocked = true,
                result => return Poll::Ready(result),
            }
        }
    }
}

struct Wait {
    task: Task<io::Result<()>>,
    callers: Arc<Callers>,
}

impl Wait {
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // A task handle stores one waker. Let every caller waiting on this direction retry.
        self.callers.register(cx.waker());
        let waker = waker_ref(&self.callers);
        let result = ready!(Pin::new(&mut self.task).poll(&mut Context::from_waker(&waker)));
        Poll::Ready(result?)
    }
}

#[derive(Default)]
struct Callers(Mutex<SmallVec<[Waker; 2]>>);

impl Callers {
    fn register(&self, waker: &Waker) {
        let mut callers = self.0.lock().unwrap();
        if !callers.iter().any(|other| other.will_wake(waker)) {
            callers.push(waker.clone());
        }
    }
}

impl ArcWake for Callers {
    fn wake_by_ref(this: &Arc<Self>) {
        let callers = mem::take(&mut *this.0.lock().unwrap());
        for waker in callers {
            waker.wake();
        }
    }
}

pub(crate) async fn tcp(address: SocketAddr) -> io::Result<IoSource> {
    let stream = TcpStream::connect(address).await?;
    let socket = stream
        .into_poll_fd()?
        .into_inner()
        .try_unwrap()
        .map_err(|_| io::Error::other("connected TCP socket is still shared"))?;
    socket.set_nonblocking(true)?;
    Ok(OwnedFd::from(socket).into())
}

pub(crate) async fn unix(path: PathBuf) -> io::Result<IoSource> {
    let addr = match path.as_os_str().as_bytes().split_first() {
        Some((0, name)) => SocketAddrUnix::new_abstract_name(name)?,
        _ => SocketAddrUnix::new(path.as_path())?,
    };
    let socket = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )?;
    loop {
        match connect(&socket, &addr) {
            Ok(()) | Err(Errno::ISCONN) => return Ok(socket.into()),
            Err(Errno::INTR) => continue,
            // A full Linux Unix listen queue rejects the attempt, rather than starting a
            // connection. Writability on the client cannot tell us when the queue has space.
            Err(Errno::AGAIN) => compio::time::sleep(Duration::from_millis(10)).await,
            Err(e) => return Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::Write, num::NonZeroUsize, os::unix::net::UnixStream, pin::pin, sync::mpsc, task::Wake,
    };

    use super::*;

    struct Signal(mpsc::Sender<()>);

    impl Wake for Signal {
        fn wake(self: Arc<Self>) {
            self.0.send(()).unwrap();
        }
    }

    #[test]
    fn readiness_wakes_both_callers_outside_the_runtime() {
        let dispatcher = Dispatcher::builder()
            .worker_threads(NonZeroUsize::MIN)
            .build()
            .unwrap();
        let (reader, mut writer) = UnixStream::pair().unwrap();
        let source = IoSource::from(OwnedFd::from(reader));
        let registration = register(source.clone(), Arc::new(dispatcher)).unwrap();
        let poll = |waker: &Waker| {
            registration.poll_io(&mut Context::from_waker(waker), Interest::Readable, || {
                Ok(rustix::io::read(&source, &mut [0u8; 1])?)
            })
        };
        let waiters = [(); 2].map(|()| {
            let (tx, rx) = mpsc::channel();
            let waker = Waker::from(Arc::new(Signal(tx)));
            assert!(poll(&waker).is_pending());
            (waker, rx)
        });
        writer.write_all(b"ab").unwrap();
        for (waker, rx) in waiters {
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(matches!(poll(&waker), Poll::Ready(Ok(1))));
        }
    }

    #[test]
    fn unix_waits_for_room_in_an_abstract_listener_queue() {
        let name = format!("yaki-backlog-{}", std::process::id());
        let addr = SocketAddrUnix::new_abstract_name(name.as_bytes()).unwrap();
        let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
        let listener = socket_with(AddressFamily::UNIX, SocketType::STREAM, flags, None).unwrap();
        rustix::net::bind(&listener, &addr).unwrap();
        rustix::net::listen(&listener, 0).unwrap();
        let first = socket_with(AddressFamily::UNIX, SocketType::STREAM, flags, None).unwrap();
        connect(&first, &addr).unwrap();

        compio::runtime::Runtime::new().unwrap().block_on(async {
            let mut second = pin!(unix(PathBuf::from(format!("\0{name}"))));
            assert!(futures_util::poll!(&mut second).is_pending());
            drop(rustix::net::accept(&listener).unwrap());
            let _connected = compio::time::timeout(Duration::from_secs(5), second)
                .await
                .unwrap()
                .unwrap();
            drop(rustix::net::accept(&listener).unwrap());
        });
    }
}
