//! Private paired speech process authentication. Scope/job authorization is
//! separate. Never call this offload boundary from an audio callback.
use crate::Channel;
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    io::{self, ErrorKind},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    ptr,
};
use tokio::{io::unix::AsyncFd, net::UnixStream};

/// Selects one item in a closed, build-owned pair; not a wire property.
#[derive(Clone, Copy)]
pub enum LocalSpeechRole {
    Controller,
    Companion,
}

impl LocalSpeechRole {
    fn opposite(self) -> &'static CStr {
        match self {
            Self::Controller => c"rpt-advanced-speech.service",
            Self::Companion => c"rpt-advanced.service",
        }
    }
}

/// A version-negotiated connection that owns a live kernel peer descriptor.
pub struct CheckedSpeechChannel {
    channel: Channel,
    peer: AsyncFd<OwnedFd>,
    invocation: [u8; 16],
}

impl CheckedSpeechChannel {
    /// Both roles supply their local role, never an expected PID from the peer.
    /// The caller owns a bounded setup slot through this off-thread verification.
    pub async fn negotiate(stream: UnixStream, local: LocalSpeechRole) -> io::Result<Self> {
        let (stream, fd, invocation, uid, pid) =
            tokio::task::spawn_blocking(move || prove(stream, local))
                .await
                .map_err(io::Error::other)??;
        ensure_alive(&fd)?;
        let channel = match local {
            LocalSpeechRole::Controller => Channel::connect(stream, uid, Some(pid)).await?,
            LocalSpeechRole::Companion => Channel::negotiate(stream, uid).await?,
        };
        ensure_alive(&fd)?;
        Ok(Self {
            channel,
            // SAFETY: fd owns the live kernel pidfd; this private field never
            // replaces or closes it before AsyncFd deregisters and drops it.
            peer: unsafe { AsyncFd::register(fd) }?,
            invocation,
        })
    }

    /// PID1's process incarnation, not a station, catalog, generation or grant.
    pub fn invocation(&self) -> [u8; 16] {
        self.invocation
    }

    /// Access only the already verified stream, failing closed if its peer died.
    pub fn channel(&mut self) -> io::Result<&mut Channel> {
        ensure_alive(self.peer.get_ref())?;
        Ok(&mut self.channel)
    }

    pub(crate) async fn scope_frame(&mut self) -> io::Result<zeroize::Zeroizing<Vec<u8>>> {
        ensure_alive(self.peer.get_ref())?;
        tokio::select! {
            biased;
            _ = self.peer.readable() => Err(denied()),
            frame = self.channel.receive_bytes() => {
                ensure_alive(self.peer.get_ref())?;
                frame
            }
        }
    }

    pub(crate) async fn receive_reference(
        &mut self,
        mark: u8,
        bytes: u64,
    ) -> io::Result<std::fs::File> {
        self.require_live()?;
        tokio::select! {
            biased;
            _ = self.peer.readable() => Err(denied()),
            received = crate::reference::receive(&mut self.channel, mark, bytes) => {
                self.require_live()?;
                received
            }
        }
    }

    pub(crate) fn require_live(&self) -> io::Result<()> {
        ensure_alive(self.peer.get_ref())
    }

    /// Wake on transport loss or kernel process retirement.
    pub async fn interrupted(&mut self) {
        tokio::select! {
            _ = self.peer.readable() => {}
            _ = self.channel.interrupted() => {}
        }
    }
}

fn denied() -> io::Error {
    ErrorKind::PermissionDenied.into()
}

fn require(ok: bool) -> io::Result<()> {
    ok.then_some(()).ok_or_else(denied)
}

fn peer_account(uid: u32) -> io::Result<()> {
    require(uid != 0)?;
    require(uid == rustix::process::geteuid().as_raw())
}

fn pidfd_result(status: c_int, number: c_int) -> io::Result<()> {
    require(status == 0)?;
    require(number >= 0)
}

// Check the returned width only after claiming the kernel's descriptor.
fn pidfd_width(size: libc::socklen_t) -> io::Result<()> {
    require(size as usize == size_of::<c_int>())
}

fn ensure_alive(fd: &OwnedFd) -> io::Result<()> {
    let mut probe = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: timeout zero; one mutable initialized pollfd.
    if unsafe { libc::poll(&mut probe, 1, 0) } == 0 {
        Ok(())
    } else {
        Err(denied())
    }
}

type Proven = (UnixStream, OwnedFd, [u8; 16], u32, i32);

fn prove(stream: UnixStream, local: LocalSpeechRole) -> io::Result<Proven> {
    let credentials = stream.peer_cred()?;
    let uid = credentials.uid();
    let pid = credentials
        .pid()
        .filter(|pid| *pid > 0)
        .ok_or_else(denied)?;
    peer_account(uid)?;
    let mut number: c_int = -1;
    let mut size = std::mem::size_of_val(&number) as libc::socklen_t;
    // SAFETY: this socket stays owned; both output pointers are to initialized
    // storage and specify the exact size of a descriptor number.
    let status = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERPIDFD,
            (&mut number as *mut c_int).cast(),
            &mut size,
        )
    };
    pidfd_result(status, number)?;
    // SAFETY: a successful SO_PEERPIDFD returned a new owned descriptor.
    let fd = unsafe { OwnedFd::from_raw_fd(number) };
    pidfd_width(size)?;
    ensure_alive(&fd)?;
    let invocation = systemd_invocation(&fd, local, pid as u32)?;
    ensure_alive(&fd)?;
    Ok((stream, fd, invocation, uid, pid))
}

// libsystemd's opaque objects are ref-counted and never sent to another thread.
#[repr(C)]
struct Bus {
    _opaque: [u8; 0],
}
#[repr(C)]
struct Message {
    _opaque: [u8; 0],
}

#[link(name = "systemd", kind = "dylib")]
unsafe extern "C" {
    fn sd_bus_new(bus: *mut *mut Bus) -> c_int;
    fn sd_bus_unref(bus: *mut Bus) -> *mut Bus;
    fn sd_bus_message_unref(msg: *mut Message) -> *mut Message;
    fn sd_bus_set_address(bus: *mut Bus, address: *const c_char) -> c_int;
    fn sd_bus_set_bus_client(bus: *mut Bus, enabled: c_int) -> c_int;
    fn sd_bus_negotiate_fds(bus: *mut Bus, enabled: c_int) -> c_int;
    fn sd_bus_set_method_call_timeout(bus: *mut Bus, micros: u64) -> c_int;
    fn sd_bus_start(bus: *mut Bus) -> c_int;
    fn sd_bus_can_send(bus: *mut Bus, ty: c_char) -> c_int;
    fn sd_bus_call_method(
        bus: *mut Bus,
        destination: *const c_char,
        path: *const c_char,
        interface: *const c_char,
        name: *const c_char,
        err: *mut c_void,
        reply: *mut *mut Message,
        types: *const c_char,
        ...
    ) -> c_int;
    fn sd_bus_message_read(msg: *mut Message, types: *const c_char, ...) -> c_int;
    fn sd_bus_message_read_array(
        msg: *mut Message,
        element: c_char,
        bytes: *mut *const c_void,
        size: *mut usize,
    ) -> c_int;
    fn sd_bus_message_at_end(msg: *mut Message, complete: c_int) -> c_int;
    fn sd_bus_message_get_sender(msg: *mut Message) -> *const c_char;
    fn sd_bus_get_property_trivial(
        bus: *mut Bus,
        destination: *const c_char,
        path: *const c_char,
        interface: *const c_char,
        name: *const c_char,
        err: *mut c_void,
        ty: c_char,
        out: *mut c_void,
    ) -> c_int;
    fn sd_bus_get_property(
        bus: *mut Bus,
        destination: *const c_char,
        path: *const c_char,
        interface: *const c_char,
        name: *const c_char,
        err: *mut c_void,
        reply: *mut *mut Message,
        types: *const c_char,
    ) -> c_int;
}

// The sd-bus calls below use distinct contracts. In particular a zero
// result is valid for setup, but cannot prove a field or FD support.
fn bus_call(status: c_int) -> io::Result<()> {
    require(status >= 0)
}

fn bus_item(status: c_int) -> io::Result<()> {
    require(status > 0)
}

fn bus_end(status: c_int) -> io::Result<()> {
    require(status == 1)
}

fn present<T>(value: *const T) -> io::Result<()> {
    require(!value.is_null())
}

fn invocation_layout(bytes: *const c_void, size: usize) -> io::Result<()> {
    present(bytes)?;
    require(size == 16)
}

fn active_invocation(id: &[u8; 16]) -> io::Result<()> {
    require(*id != [0; 16])
}

fn unique_sender(sender: &CStr) -> io::Result<()> {
    require(sender.to_bytes().starts_with(b":"))
}

fn same_identity<T: Eq>(actual: T, expected: T) -> io::Result<()> {
    require(actual == expected)
}

struct OnBus(*mut Bus);
impl Drop for OnBus {
    fn drop(&mut self) {
        // SAFETY: at most one owned bus reference; libsystemd accepts NULL.
        unsafe { sd_bus_unref(self.0) };
    }
}
struct Reply(*mut Message);
impl Drop for Reply {
    fn drop(&mut self) {
        // SAFETY: at most one owned message reference; libsystemd accepts NULL.
        unsafe { sd_bus_message_unref(self.0) };
    }
}
impl Reply {
    fn invocation(&self) -> io::Result<[u8; 16]> {
        let mut bytes = ptr::null();
        let mut size = 0;
        // SAFETY: the caller owns a message positioned at an expected array;
        // output storage matches sd-bus and the bytes are copied while borrowed.
        let read =
            unsafe { sd_bus_message_read_array(self.0, b'y' as c_char, &mut bytes, &mut size) };
        bus_item(read)?;
        invocation_layout(bytes, size)?;
        let mut result = [0u8; 16];
        // SAFETY: the validated message contains exactly 16 bytes.
        unsafe { ptr::copy_nonoverlapping(bytes.cast::<u8>(), result.as_mut_ptr(), size) };
        active_invocation(&result)?;
        Ok(result)
    }
}

// Keep each systemd call with the storage it initializes. A disconnected
// bus must never yield a usable reply, PID or invocation.
impl OnBus {
    fn lookup_peer(&self, fd: &OwnedFd) -> io::Result<Reply> {
        let mut who = Reply(ptr::null_mut());
        // SAFETY: the borrowed descriptor stays open and the reply owns
        // any message returned by the manager.
        unsafe {
            bus_call(sd_bus_call_method(
                self.0,
                c"org.freedesktop.systemd1".as_ptr(),
                c"/org/freedesktop/systemd1".as_ptr(),
                c"org.freedesktop.systemd1.Manager".as_ptr(),
                c"GetUnitByPIDFD".as_ptr(),
                ptr::null_mut(),
                &mut who.0,
                c"h".as_ptr(),
                fd.as_raw_fd(),
            ))?;
        }
        Ok(who)
    }

    fn main_pid(&self, sender: &CStr, path: &CStr) -> io::Result<u32> {
        let mut main = 0u32;
        // SAFETY: both strings outlive the call. MainPID has D-Bus type u.
        unsafe {
            bus_call(sd_bus_get_property_trivial(
                self.0,
                sender.as_ptr(),
                path.as_ptr(),
                c"org.freedesktop.systemd1.Service".as_ptr(),
                c"MainPID".as_ptr(),
                ptr::null_mut(),
                b'u' as c_char,
                (&mut main as *mut u32).cast(),
            ))?;
        }
        Ok(main)
    }

    fn current_invocation(&self, sender: &CStr, path: &CStr) -> io::Result<[u8; 16]> {
        let mut current = Reply(ptr::null_mut());
        // SAFETY: the strings are borrowed for this call, and the reply
        // owns the message until the byte array has been copied.
        unsafe {
            bus_call(sd_bus_get_property(
                self.0,
                sender.as_ptr(),
                path.as_ptr(),
                c"org.freedesktop.systemd1.Unit".as_ptr(),
                c"InvocationID".as_ptr(),
                ptr::null_mut(),
                &mut current.0,
                c"ay".as_ptr(),
            ))?;
        }
        current.invocation()
    }
}

fn systemd_invocation(fd: &OwnedFd, role: LocalSpeechRole, pid: u32) -> io::Result<[u8; 16]> {
    let mut bus = OnBus(ptr::null_mut());
    let mut unit = ptr::null::<c_char>();
    let mut path = ptr::null::<c_char>();
    // SAFETY: all out-parameters match the declared ABI and documented format
    // signatures; bus/message references are retained until borrowed pointers
    // are no longer used. No user-supplied destination or method is invoked.
    unsafe {
        bus_call(sd_bus_new(&mut bus.0))?;
        let address = c"unix:path=/run/dbus/system_bus_socket";
        bus_call(sd_bus_set_address(bus.0, address.as_ptr()))?;
        bus_call(sd_bus_set_bus_client(bus.0, 1))?;
        bus_call(sd_bus_negotiate_fds(bus.0, 1))?;
        bus_call(sd_bus_set_method_call_timeout(bus.0, 2_000_000))?;
        bus_call(sd_bus_start(bus.0))?;
        bus_item(sd_bus_can_send(bus.0, b'h' as c_char))?;
        let who = bus.lookup_peer(fd)?;
        let read = sd_bus_message_read(who.0, c"os".as_ptr(), &raw mut path, &raw mut unit);
        bus_item(read)?;
        present(path)?;
        present(unit)?;
        same_identity(CStr::from_ptr(unit), role.opposite())?;
        let invocation = who.invocation()?;
        let sender = sd_bus_message_get_sender(who.0);
        bus_end(sd_bus_message_at_end(who.0, 1))?;
        present(sender)?;
        let sender = CStr::from_ptr(sender);
        unique_sender(sender)?;
        let path = CStr::from_ptr(path);
        let main = bus.main_pid(sender, path)?;
        same_identity(main, pid)?;
        let current = bus.current_invocation(sender, path)?;
        same_identity(current, invocation)?;
        Ok(invocation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_opposite_service_identity_is_selected() {
        assert_eq!(
            LocalSpeechRole::Controller.opposite(),
            c"rpt-advanced-speech.service"
        );
        assert_eq!(
            LocalSpeechRole::Companion.opposite(),
            c"rpt-advanced.service"
        );
    }

    fn refused(result: io::Result<()>) {
        assert_eq!(result.unwrap_err().kind(), ErrorKind::PermissionDenied);
    }

    #[test]
    fn peer_requires_a_nonroot_local_account_and_one_descriptor() {
        refused(peer_account(0));
        let uid = rustix::process::geteuid().as_raw();
        refused(peer_account(if uid == 1 { 2 } else { 1 }));
        refused(pidfd_result(-1, -1));
        refused(pidfd_result(0, -1));
        refused(pidfd_width(0));
        refused(pidfd_width(2 * size_of::<c_int>() as libc::socklen_t));
    }

    #[test]
    fn disconnected_bus_cannot_prove_any_part_of_the_peer_identity() {
        use rustix::process::{PidfdFlags, getpid, pidfd_open};

        let mut bus = OnBus(ptr::null_mut());
        // SAFETY: OnBus owns the new reference. Leave it disconnected so
        // none of these queries can reach a system bus.
        bus_call(unsafe { sd_bus_new(&mut bus.0) }).unwrap();
        let fd = pidfd_open(getpid(), PidfdFlags::empty()).unwrap();
        let sender = c":1.42";
        let path = c"/org/freedesktop/systemd1/unit/rpt_2dadvanced_2eservice";
        refused(bus.lookup_peer(&fd).map(|_| ()));
        refused(bus.main_pid(sender, path).map(|_| ()));
        refused(bus.current_invocation(sender, path).map(|_| ()));
    }

    #[test]
    fn failed_calls_absent_values_and_unfinished_replies_deny_access() {
        refused(bus_call(-libc::ENOTCONN));
        refused(bus_item(-libc::EBADMSG));
        refused(bus_item(0));
        refused(bus_end(-libc::EBADMSG));
        refused(bus_end(0));
        refused(bus_end(2));
        refused(present(ptr::null::<c_char>()));
        refused(unique_sender(c"org.freedesktop.systemd1"));
    }

    #[test]
    fn incomplete_or_retired_invocations_are_rejected() {
        let unset = [0u8; 16];
        refused(invocation_layout(ptr::null(), unset.len()));
        for size in [0, 15, 17] {
            refused(invocation_layout(unset.as_ptr().cast(), size));
        }
        refused(active_invocation(&unset));
        refused(same_identity([1u8; 16], [2u8; 16]));
        refused(same_identity(
            LocalSpeechRole::Controller.opposite(),
            c"rpt-advanced.service",
        ));
    }

    #[test]
    fn peer_descriptor_stops_proving_liveness_after_its_child_exits() {
        use rustix::process::{Pid, PidfdFlags, pidfd_open};
        use std::process::{Command, Stdio};

        // Keep stdin open until wait() closes it. No signals or sleeps.
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let descriptor = pidfd_open(Pid::from_child(&child), PidfdFlags::empty());
        let before = descriptor.as_ref().map(ensure_alive);
        let pid = child.id();
        assert!(child.wait().unwrap().success());
        before.unwrap().unwrap();
        refused(ensure_alive(&descriptor.unwrap()));
        refused(same_identity(pid, std::process::id()));
    }
}
