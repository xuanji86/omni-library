//! Bonjour through the system's dns_sd API (part of libSystem on macOS and
//! iOS). The Mac advertises its share; iPhone and iPad look for it.
#[cfg(any(target_os = "ios", test))]
use std::ffi::CStr;
use std::ffi::{c_char, c_void, CString};

pub const SERVICE: &str = "_omnilibrary._tcp";
#[cfg(any(target_os = "ios", test))]
const DENIED: &str = "请在“设置”中允许 Omni Library 访问本地网络";

#[repr(C)]
struct Opaque {
    _p: [u8; 0],
}
type Ref = *mut Opaque;

#[allow(non_snake_case)]
extern "C" {
    #[cfg(target_os = "macos")]
    fn DNSServiceRegister(
        sdRef: *mut Ref,
        flags: u32,
        interfaceIndex: u32,
        name: *const c_char,
        regtype: *const c_char,
        domain: *const c_char,
        host: *const c_char,
        port: u16,
        txtLen: u16,
        txtRecord: *const c_void,
        callBack: *const c_void,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceRefDeallocate(sdRef: Ref);
    #[cfg(any(target_os = "ios", test))]
    fn DNSServiceBrowse(
        sdRef: *mut Ref,
        flags: u32,
        interfaceIndex: u32,
        regtype: *const c_char,
        domain: *const c_char,
        callBack: BrowseReply,
        context: *mut c_void,
    ) -> i32;
    #[cfg(any(target_os = "ios", test))]
    fn DNSServiceResolve(
        sdRef: *mut Ref,
        flags: u32,
        interfaceIndex: u32,
        name: *const c_char,
        regtype: *const c_char,
        domain: *const c_char,
        callBack: ResolveReply,
        context: *mut c_void,
    ) -> i32;
    #[cfg(any(target_os = "ios", test))]
    fn DNSServiceRefSockFD(sdRef: Ref) -> i32;
    #[cfg(any(target_os = "ios", test))]
    fn DNSServiceProcessResult(sdRef: Ref) -> i32;
}

/// SHA-256 of a certificate, as hex: how a share names its identity.
pub fn fingerprint(der: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, der)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Six digits both screens show while pairing. A device that talks to anyone
/// but this Mac sees another certificate, so its digits differ.
pub fn code(fingerprint: &str, device: &str, mac: &str) -> String {
    let d = ring::digest::digest(
        &ring::digest::SHA256,
        format!("omni-pair:{fingerprint}:{device}:{mac}").as_bytes(),
    );
    let n = u32::from_be_bytes(d.as_ref()[..4].try_into().unwrap());
    format!("{:06}", n % 1_000_000)
}

/// TXT record: length-prefixed "key=value" strings.
#[cfg(any(target_os = "macos", test))]
pub fn txt(pairs: &[(&str, &str)]) -> Vec<u8> {
    let mut out = vec![];
    for (k, v) in pairs {
        let item = format!("{k}={v}");
        out.push(item.len().min(255) as u8);
        out.extend_from_slice(&item.as_bytes()[..item.len().min(255)]);
    }
    out
}
#[cfg(any(target_os = "ios", test))]
pub fn txt_value<'a>(record: &'a [u8], key: &str) -> Option<&'a str> {
    let mut rest = record;
    while let Some((&len, tail)) = rest.split_first() {
        let (item, next) = tail.split_at_checked(len as usize)?;
        if let Some(v) = std::str::from_utf8(item)
            .ok()
            .and_then(|s| s.strip_prefix(key)?.strip_prefix('='))
        {
            return Some(v);
        }
        rest = next;
    }
    None
}

/// An advertisement that lasts until dropped. The computer's own name is the
/// service name, so a renamed Mac shows its new name.
#[cfg(target_os = "macos")]
pub struct Advert(Ref);
// SAFETY: the reference is only deallocated, once, by its owner.
#[cfg(target_os = "macos")]
unsafe impl Send for Advert {}
#[cfg(target_os = "macos")]
unsafe impl Sync for Advert {}
#[cfg(target_os = "macos")]
impl Advert {
    pub fn new(port: u16, txt: &[u8]) -> Result<Self, String> {
        let kind = CString::new(SERVICE).unwrap();
        // The installed Mac app may already advertise under the computer name.
        // Isolate concurrent test instances without changing production discovery.
        #[cfg(test)]
        let instance = CString::new(format!("Omni QA {} {port}", std::process::id())).unwrap();
        #[cfg(test)]
        let name = instance.as_ptr();
        #[cfg(not(test))]
        let name = std::ptr::null();
        let mut r: Ref = std::ptr::null_mut();
        // SAFETY: all pointers outlive the synchronous call; a null callback
        // is allowed and means no reply is ever processed for this ref.
        let err = unsafe {
            DNSServiceRegister(
                &mut r,
                0,
                0,
                name,
                kind.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                port.to_be(),
                txt.len() as u16,
                txt.as_ptr().cast(),
                std::ptr::null(),
                std::ptr::null_mut(),
            )
        };
        if err != 0 || r.is_null() {
            return Err("无法在局域网中广播".into());
        }
        Ok(Self(r))
    }
}
#[cfg(target_os = "macos")]
impl Drop for Advert {
    fn drop(&mut self) {
        // SAFETY: created by DNSServiceRegister and released only here.
        unsafe { DNSServiceRefDeallocate(self.0) }
    }
}

#[cfg(any(target_os = "ios", test))]
type BrowseReply =
    extern "C" fn(Ref, u32, u32, i32, *const c_char, *const c_char, *const c_char, *mut c_void);
#[cfg(any(target_os = "ios", test))]
type ResolveReply = extern "C" fn(
    Ref,
    u32,
    u32,
    i32,
    *const c_char,
    *const c_char,
    u16,
    u16,
    *const u8,
    *mut c_void,
);

#[cfg(any(target_os = "ios", test))]
#[derive(Debug, Clone, serde::Serialize)]
pub struct Found {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
}

/// Every share answering within `wait`. Blocking; call off the main thread.
#[cfg(any(target_os = "ios", test))]
pub fn browse(wait: std::time::Duration) -> Result<Vec<Found>, String> {
    use std::time::Instant;
    struct Seen {
        services: Vec<(String, String, u32)>,
        denied: bool,
    }
    extern "C" fn on_browse(
        _: Ref,
        flags: u32,
        interface: u32,
        err: i32,
        name: *const c_char,
        regtype: *const c_char,
        domain: *const c_char,
        ctx: *mut c_void,
    ) {
        const ADD: u32 = 0x2;
        const POLICY_DENIED: i32 = -65570;
        // SAFETY: ctx is the Seen passed to DNSServiceBrowse, alive during
        // processing; dns_sd strings are valid C strings for this call.
        let seen = unsafe { &mut *(ctx as *mut Seen) };
        if err == POLICY_DENIED {
            seen.denied = true;
        }
        if err != 0 || flags & ADD == 0 {
            return;
        }
        let s = |p: *const c_char| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
        seen.services
            .push((s(name), format!("{}|{}", s(regtype), s(domain)), interface));
    }
    extern "C" fn on_resolve(
        _: Ref,
        _: u32,
        _: u32,
        err: i32,
        _: *const c_char,
        host: *const c_char,
        port: u16,
        len: u16,
        txt: *const u8,
        ctx: *mut c_void,
    ) {
        // SAFETY: ctx is the Option<Found> passed below; pointers are valid
        // for the duration of the callback.
        let out = unsafe { &mut *(ctx as *mut Option<(String, u16, Vec<u8>)>) };
        if err == 0 {
            let host = unsafe { CStr::from_ptr(host) }
                .to_string_lossy()
                .into_owned();
            let record = unsafe { std::slice::from_raw_parts(txt, len as usize) }.to_vec();
            *out = Some((host, u16::from_be(port), record));
        }
    }
    // Pump one ref until `done` or the deadline.
    fn pump(r: Ref, until: Instant, done: &dyn Fn() -> bool) {
        // SAFETY: r is a live ref owned by the caller.
        let fd = unsafe { DNSServiceRefSockFD(r) };
        while !done() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() || fd < 0 {
                return;
            }
            let mut p = libc_poll {
                fd,
                events: 1,
                revents: 0,
            };
            // SAFETY: one pollfd on the stack.
            let n = unsafe { poll(&mut p, 1, left.as_millis().min(1000) as i32) };
            if n > 0 {
                // SAFETY: the fd is readable; this runs the callbacks.
                unsafe { DNSServiceProcessResult(r) };
            }
        }
    }
    #[repr(C)]
    #[allow(non_camel_case_types)]
    struct libc_poll {
        fd: i32,
        events: i16,
        revents: i16,
    }
    extern "C" {
        fn poll(fds: *mut libc_poll, n: u32, timeout: i32) -> i32;
    }

    let kind = CString::new(SERVICE).unwrap();
    let mut seen = Seen {
        services: vec![],
        denied: false,
    };
    let mut r: Ref = std::ptr::null_mut();
    // SAFETY: seen outlives every pump of r; r is deallocated below.
    let err = unsafe {
        DNSServiceBrowse(
            &mut r,
            0,
            0,
            kind.as_ptr(),
            std::ptr::null(),
            on_browse,
            (&mut seen as *mut Seen).cast(),
        )
    };
    if err != 0 || r.is_null() {
        return Err(DENIED.into());
    }
    let start = Instant::now();
    pump(r, start + wait, &|| false);
    unsafe { DNSServiceRefDeallocate(r) };
    if seen.denied && seen.services.is_empty() {
        return Err(DENIED.into());
    }
    let mut found = vec![];
    for (name, kd, interface) in seen.services {
        let (regtype, domain) = kd.split_once('|').unwrap_or((&kd, "local."));
        let (n, t, d) = (
            CString::new(name.clone()).map_err(|_| "名称无效")?,
            CString::new(regtype).map_err(|_| "名称无效")?,
            CString::new(domain).map_err(|_| "名称无效")?,
        );
        let mut out: Option<(String, u16, Vec<u8>)> = None;
        let mut rr: Ref = std::ptr::null_mut();
        // SAFETY: out outlives the pump; rr is deallocated right after.
        let err = unsafe {
            DNSServiceResolve(
                &mut rr,
                0,
                interface,
                n.as_ptr(),
                t.as_ptr(),
                d.as_ptr(),
                on_resolve,
                (&mut out as *mut Option<(String, u16, Vec<u8>)>).cast(),
            )
        };
        if err != 0 || rr.is_null() {
            continue;
        }
        let slot = &out as *const Option<(String, u16, Vec<u8>)>;
        // SAFETY: read-only peek at the slot the callback fills.
        pump(
            rr,
            Instant::now() + std::time::Duration::from_secs(2),
            &|| unsafe { (*slot).is_some() },
        );
        unsafe { DNSServiceRefDeallocate(rr) };
        if let Some((host, port, record)) = out {
            if let Some(fp) = txt_value(&record, "fp") {
                if !found.iter().any(|f: &Found| f.fingerprint == fp) {
                    found.push(Found {
                        name,
                        host: host.trim_end_matches('.').to_owned(),
                        port,
                        fingerprint: fp.to_owned(),
                    });
                }
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    // Needs this Mac's local network permission and a working mDNS
    // responder, so it runs by hand: cargo test -- --ignored bonjour
    #[test]
    #[ignore = "needs local network permission"]
    fn a_browse_finds_an_advert() {
        let _ad = Advert::new(4242, &txt(&[("v", "1"), ("fp", "feedbeef")])).unwrap();
        let found = browse(std::time::Duration::from_secs(2)).unwrap();
        let me = found
            .iter()
            .find(|f| f.fingerprint == "feedbeef")
            .expect("advert not found");
        assert_eq!(me.port, 4242);
    }
    #[test]
    fn txt_round_trip() {
        let r = txt(&[("v", "1"), ("fp", "abcd")]);
        assert_eq!(txt_value(&r, "fp"), Some("abcd"));
        assert_eq!(txt_value(&r, "v"), Some("1"));
        assert_eq!(txt_value(&r, "f"), None);
        assert_eq!(txt_value(&[9, b'a'], "a"), None);
    }
}
