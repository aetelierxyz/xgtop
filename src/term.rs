use std::io;
use std::mem::MaybeUninit;
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::Duration;

const RESTORE: &[u8] = b"\x1b[?1049l\x1b[?25h\x1b[0m";
const HANDLED: [libc::c_int; 4] = [libc::SIGTERM, libc::SIGHUP, libc::SIGINT, libc::SIGQUIT];

static mut SAVED: MaybeUninit<libc::termios> = MaybeUninit::uninit();
static HAVE_SAVED: AtomicBool = AtomicBool::new(false);
static PENDING: AtomicI32 = AtomicI32::new(0);
static WAKE: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_signal(sig: libc::c_int) {
    if PENDING
        .compare_exchange(0, sig, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        let fd = WAKE.load(Ordering::SeqCst);
        if fd >= 0 {
            let b = [0u8];
            unsafe {
                libc::write(fd, b.as_ptr().cast(), 1);
            }
        }
        return;
    }
    unsafe {
        if HAVE_SAVED.load(Ordering::SeqCst) {
            libc::tcsetattr(0, libc::TCSANOW, (&raw const SAVED).cast());
        }
        libc::write(1, RESTORE.as_ptr().cast(), RESTORE.len());
        libc::signal(sig, libc::SIG_DFL);
        libc::raise(sig);
    }
}

fn mask() -> libc::sigset_t {
    unsafe {
        let mut set = MaybeUninit::<libc::sigset_t>::zeroed().assume_init();
        libc::sigemptyset(&mut set);
        for s in HANDLED {
            libc::sigaddset(&mut set, s);
        }
        libc::sigaddset(&mut set, libc::SIGWINCH);
        set
    }
}

pub fn block_signals() {
    let set = mask();
    unsafe {
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
}

pub fn unblock_signals() {
    let set = mask();
    unsafe {
        libc::pthread_sigmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut());
    }
}

pub fn install_handlers(wake: RawFd) {
    WAKE.store(wake, Ordering::SeqCst);
    unsafe {
        if libc::tcgetattr(0, (&raw mut SAVED).cast()) == 0 {
            HAVE_SAVED.store(true, Ordering::SeqCst);
        }
        for s in HANDLED {
            let mut sa = MaybeUninit::<libc::sigaction>::zeroed().assume_init();
            sa.sa_sigaction = on_signal as *const () as libc::sighandler_t;
            libc::sigemptyset(&mut sa.sa_mask);
            sa.sa_flags = 0;
            libc::sigaction(s, &sa, std::ptr::null_mut());
        }
    }
}

pub fn pending() -> Option<i32> {
    match PENDING.load(Ordering::SeqCst) {
        0 => None,
        s => Some(s),
    }
}

pub fn is_interactive() -> bool {
    unsafe { libc::isatty(0) == 1 && libc::isatty(1) == 1 }
}

pub struct Pipe {
    read: RawFd,
    write: RawFd,
}

impl Pipe {
    pub fn new() -> io::Result<Self> {
        let mut fds = [0 as libc::c_int; 2];
        let r = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            read: fds[0],
            write: fds[1],
        })
    }

    pub fn write_fd(&self) -> RawFd {
        self.write
    }

    pub fn drain(&self) {
        let mut buf = [0u8; 64];
        loop {
            let n = unsafe { libc::read(self.read, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
        }
    }

    pub fn wait(&self, timeout: Option<Duration>) -> io::Result<Wake> {
        let mut fds = [
            libc::pollfd {
                fd: 0,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: self.read,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let ms = match timeout {
            Some(d) => d.as_micros().div_ceil(1000).min(i32::MAX as u128) as libc::c_int,
            None => -1,
        };
        let r = unsafe { libc::poll(fds.as_mut_ptr(), 2, ms) };
        if r < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                return Ok(Wake::Ready);
            }
            return Err(e);
        }
        if r == 0 {
            return Ok(Wake::Timeout);
        }
        if fds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
            return Ok(Wake::Hangup);
        }
        Ok(Wake::Ready)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    Ready,
    Timeout,
    Hangup,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_self_pipe_wakes_and_drains() {
        let p = Pipe::new().unwrap();
        let b = [1u8; 3];
        unsafe {
            libc::write(p.write_fd(), b.as_ptr().cast(), 3);
        }
        let mut fds = [libc::pollfd {
            fd: p.read,
            events: libc::POLLIN,
            revents: 0,
        }];
        assert_eq!(unsafe { libc::poll(fds.as_mut_ptr(), 1, 0) }, 1);
        p.drain();
        fds[0].revents = 0;
        assert_eq!(unsafe { libc::poll(fds.as_mut_ptr(), 1, 0) }, 0);
    }
}
