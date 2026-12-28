//! Endpoints on Windows (Go: localipc_windows.go): a named pipe that only
//! this user can open. Its name is random, and the file at the endpoint's
//! path holds it: no other user can read that file (it is in this user's
//! data folder), so no other user can learn the name, take it first or pose
//! as the endpoint.

use std::ffi::c_void;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use aide_base::gofile;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_PIPE_BUSY, HANDLE, HLOCAL, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows_sys::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE};
use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};

use crate::Process;

const PIPE_PREFIX: &str = r"\\.\pipe\";

/// A connection to or from an endpoint.
pub enum Conn {
    Server(NamedPipeServer),
    Client(NamedPipeClient),
}

impl Conn {
    fn handle(&self) -> HANDLE {
        match self {
            Conn::Server(p) => p.as_raw_handle(),
            Conn::Client(p) => p.as_raw_handle(),
        }
    }
}

impl AsyncRead for Conn {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Conn::Server(p) => Pin::new(p).poll_read(cx, buf),
            Conn::Client(p) => Pin::new(p).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Conn {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Conn::Server(p) => Pin::new(p).poll_write(cx, buf),
            Conn::Client(p) => Pin::new(p).poll_write(cx, buf),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Conn::Server(p) => Pin::new(p).poll_flush(cx),
            Conn::Client(p) => Pin::new(p).poll_flush(cx),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Conn::Server(p) => Pin::new(p).poll_shutdown(cx),
            Conn::Client(p) => Pin::new(p).poll_shutdown(cx),
        }
    }
}

/// A security descriptor that lets only this user in.
struct Descriptor(PSECURITY_DESCRIPTOR);

// SAFETY: the descriptor is read only, by the calls that make instances.
unsafe impl Send for Descriptor {}
unsafe impl Sync for Descriptor {}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: made by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe { LocalFree(self.0 as HLOCAL) };
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// This user's SID, as a string.
fn user_sid() -> io::Result<String> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the current process's pseudo handle; token receives a handle.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut len = 0u32;
    // SAFETY: a size query.
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len) };
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    // SAFETY: buf holds len bytes, aligned for TOKEN_USER.
    let ok = unsafe { GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len) };
    let err = io::Error::last_os_error();
    // SAFETY: token is ours.
    unsafe { CloseHandle(token) };
    if ok == 0 {
        return Err(err);
    }
    // SAFETY: GetTokenInformation filled a TOKEN_USER at the buffer's start.
    let sid = unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid };
    let mut s: *mut u16 = std::ptr::null_mut();
    // SAFETY: sid points into buf; s receives a LocalAlloc'd string.
    if unsafe { ConvertSidToStringSidW(sid, &mut s) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: s is NUL-terminated.
    let n = (0..).take_while(|&i| unsafe { *s.add(i) } != 0).count();
    // SAFETY: n UTF-16 units before the NUL.
    let out = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(s, n) });
    // SAFETY: made by ConvertSidToStringSidW.
    unsafe { LocalFree(s as HLOCAL) };
    Ok(out)
}

fn only_this_user() -> io::Result<Descriptor> {
    // Only this user (and, as go-winio, no remote clients).
    let sddl = wide(&format!("D:P(A;;GA;;;{})", user_sid()?));
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: sddl is NUL-terminated; sd receives a LocalAlloc'd descriptor.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(Descriptor(sd))
}

fn random_name() -> io::Result<String> {
    let mut b = [0u8; 16];
    // SAFETY: b holds 16 bytes.
    let st = unsafe { BCryptGenRandom(std::ptr::null_mut(), b.as_mut_ptr(), 16, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    if st != 0 {
        return Err(io::Error::other(format!("random: status {st:#x}")));
    }
    Ok(format!("{PIPE_PREFIX}aide-{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>()))
}

/// An endpoint being served.
pub struct Listener {
    name: String,
    sd: Descriptor,
    next: tokio::sync::Mutex<NamedPipeServer>,
    path: PathBuf,
}

impl Listener {
    fn instance(name: &str, sd: &Descriptor, first: bool) -> io::Result<NamedPipeServer> {
        let mut sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: 0,
        };
        let mut o = ServerOptions::new();
        o.first_pipe_instance(first).reject_remote_clients(true);
        // SAFETY: sa is a SECURITY_ATTRIBUTES that outlives the call.
        unsafe { o.create_with_security_attributes_raw(name, (&raw mut sa).cast::<c_void>()) }
    }

    /// The next connection (only this user can open the pipe).
    pub async fn accept(&self) -> io::Result<Conn> {
        let mut next = self.next.lock().await;
        next.connect().await?;
        let fresh = Self::instance(&self.name, &self.sd, false)?;
        Ok(Conn::Server(std::mem::replace(&mut *next, fresh)))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Serves a new pipe and writes its name into the file at path. Within a
/// Tokio runtime.
pub fn listen(path: impl AsRef<Path>) -> io::Result<Listener> {
    let path = path.as_ref();
    let sd = only_this_user()?;
    gofile::mkdir_all(&gofile::dir(path), 0o700)?;
    let name = random_name()?;
    let first = Listener::instance(&name, &sd, true)?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    gofile::write_file(&tmp, name.as_bytes(), 0o600)?;
    // Windows replaces a file only while nobody has it open, and a client
    // may be reading the old name just then: a moment more.
    let mut tries = 50;
    loop {
        match gofile::rename(&tmp, path) {
            Ok(()) => break,
            Err(e) if tries == 0 => return Err(e),
            Err(_) => {
                tries -= 1;
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    Ok(Listener { name, sd, next: tokio::sync::Mutex::new(first), path: path.to_path_buf() })
}

/// The file at path, read letting it be replaced meanwhile (the endpoint
/// starting again writes its new name over it).
fn read_name(path: &Path) -> io::Result<String> {
    use std::io::Read;
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .open(path)
        .map_err(|e| gofile::path_error("open", path, e))?;
    let mut b = Vec::new();
    f.read_to_end(&mut b).map_err(|e| gofile::path_error("read", path, e))?;
    Ok(String::from_utf8_lossy(&b).trim().to_string())
}

/// Connects to the pipe named in the file at path, or to path itself when
/// it is a pipe's name (another program's endpoint). A busy pipe is waited
/// for: bound the call with a timeout.
pub async fn dial(path: impl AsRef<Path>) -> io::Result<Conn> {
    let path = path.as_ref();
    let mut name = path.to_string_lossy().into_owned();
    if !name.starts_with(PIPE_PREFIX) {
        name = read_name(path)?;
        if !name.starts_with(PIPE_PREFIX) {
            return Err(io::Error::other(format!("{} names no pipe", path.to_string_lossy())));
        }
    }
    loop {
        match ClientOptions::new().open(&name) {
            Ok(c) => return Ok(Conn::Client(c)),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(e) => return Err(gofile::path_error("open", Path::new(&name), e)),
        }
    }
}

/// The process at the other end of c (Go asks for the pipe's client
/// whichever end c is).
pub fn peer(c: &Conn) -> Process {
    let mut pid = 0u32;
    // SAFETY: c's handle is a pipe's.
    if unsafe { GetNamedPipeClientProcessId(c.handle(), &mut pid) } == 0 {
        return Process::default();
    }
    Process { pid: pid as i32, executable: executable(pid) }
}

fn executable(pid: u32) -> String {
    // SAFETY: a query-only handle, closed below.
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return String::new();
    }
    let mut buf = vec![0u16; 32768];
    let mut n = buf.len() as u32;
    // SAFETY: buf holds n units.
    let ok = unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut n) };
    // SAFETY: h is ours.
    unsafe { CloseHandle(h) };
    if ok == 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}
