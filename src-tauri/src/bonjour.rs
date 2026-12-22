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

/// Report each resolved share immediately. Return false to stop a targeted lookup.
/// Blocking; call off the main thread.
#[cfg(any(target_os = "ios", test))]
pub fn discover(
    wait: std::time::Duration,
    mut report: impl FnMut(Found) -> bool,
) -> Result<(), String> {
    use std::time::{Duration, Instant};
    struct Seen {
        services: std::collections::VecDeque<(String, String, String, u32)>,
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
            .push_back((s(name), s(regtype), s(domain), interface));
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
        // SAFETY: each resolver owns a stable boxed slot until deallocation.
        let out = unsafe { &mut *(ctx as *mut Option<Answer>) };
        if err == 0 && len > 0 && !txt.is_null() && !host.is_null() {
            let host = unsafe { CStr::from_ptr(host) }
                .to_string_lossy()
                .into_owned();
            let record = unsafe { std::slice::from_raw_parts(txt, len as usize) }.to_vec();
            *out = Some((host, u16::from_be(port), record));
        }
    }
    struct Service(Ref);
    impl Drop for Service {
        fn drop(&mut self) {
            // SAFETY: only successfully created refs are wrapped. No callback
            // runs outside DNSServiceProcessResult on this thread.
            unsafe { DNSServiceRefDeallocate(self.0) }
        }
    }
    type Answer = (String, u16, Vec<u8>);
    struct Resolve {
        service: Service,
        name: String,
        answer: Box<Option<Answer>>,
        deadline: Instant,
    }
    impl Service {
        fn descriptor(&self) -> libc_poll {
            libc_poll {
                // SAFETY: the ref lives until after poll returns.
                fd: unsafe { DNSServiceRefSockFD(self.0) },
                events: 1,
                revents: 0,
            }
        }
        fn process(&self, p: &libc_poll) -> bool {
            // SAFETY: process only readable fds, with their original contexts alive.
            p.revents == 0
                || (p.revents & 1 != 0 && unsafe { DNSServiceProcessResult(self.0) == 0 })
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
        services: Default::default(),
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
    let browser = Service(r);
    let until = Instant::now() + wait;
    let mut pending = Vec::<Resolve>::new();
    let mut reported = std::collections::HashSet::new();
    loop {
        let now = Instant::now();
        let browsing = !seen.denied && now < until;
        pending.retain(|v| v.deadline > now);
        // Slow or unreachable interfaces must not block other Macs. Bound the
        // number of live sockets as well as the total time spent per scan.
        // lazy: 32 concurrent resolves, share a DNSService connection for larger networks.
        while pending.len() < 32 && now < until + Duration::from_secs(2) {
            let Some((name, kind, domain, interface)) = seen.services.pop_front() else {
                break;
            };
            let (n, t, d) = (
                CString::new(name.clone()),
                CString::new(kind),
                CString::new(domain),
            );
            let (Ok(n), Ok(t), Ok(d)) = (n, t, d) else {
                continue;
            };
            let mut answer = Box::new(None::<Answer>);
            let mut rr = std::ptr::null_mut();
            // SAFETY: dns_sd copies the strings. Moving a Resolve never moves
            // its boxed callback target, which outlives its Service.
            let err = unsafe {
                DNSServiceResolve(
                    &mut rr,
                    0,
                    interface,
                    n.as_ptr(),
                    t.as_ptr(),
                    d.as_ptr(),
                    on_resolve,
                    std::ptr::from_mut(answer.as_mut()).cast(),
                )
            };
            if err == 0 && !rr.is_null() {
                pending.push(Resolve {
                    service: Service(rr),
                    name,
                    answer,
                    deadline: now.min(until) + Duration::from_secs(2),
                });
            }
        }
        if !browsing && pending.is_empty() {
            break;
        }
        let mut fds: Vec<_> = pending.iter().map(|v| v.service.descriptor()).collect();
        let mut deadline = pending.iter().map(|v| v.deadline).min().unwrap_or(until);
        if browsing {
            fds.push(browser.descriptor());
            deadline = deadline.min(until);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        // SAFETY: fds is non-empty and contains exactly the supplied pollfd count.
        let n = unsafe {
            poll(
                fds.as_mut_ptr(),
                fds.len() as u32,
                left.as_millis().max(1) as i32,
            )
        };
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err("无法查找局域网设备".into());
        }
        if browsing && !browser.process(&fds[pending.len()]) {
            seen.denied = true;
        }
        for i in (0..pending.len()).rev() {
            if fds[i].revents == 0 {
                continue;
            }
            let mut item = pending.swap_remove(i);
            if !item.service.process(&fds[i]) {
                continue;
            }
            let Some((host, port, record)) = item.answer.take() else {
                continue;
            };
            if let Some(fp) = txt_value(&record, "fp") {
                if reported.insert(fp.to_owned())
                    && !report(Found {
                        name: item.name,
                        host: host.trim_end_matches('.').to_owned(),
                        port,
                        fingerprint: fp.to_owned(),
                    })
                {
                    return Ok(());
                }
            }
        }
    }
    if seen.denied && reported.is_empty() {
        return Err(DENIED.into());
    }
    Ok(())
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
        let mut found = vec![];
        discover(std::time::Duration::from_secs(2), |mac| {
            found.push(mac);
            true
        })
        .unwrap();
        let me = found
            .iter()
            .find(|f| f.fingerprint == "feedbeef")
            .expect("advert not found");
        assert_eq!(me.port, 4242);
        assert_eq!(
            found.iter().filter(|f| f.fingerprint == "feedbeef").count(),
            1
        );
    }

    #[test]
    #[ignore = "needs local network permission"]
    fn targeted_lookup_returns_before_the_browse_deadline() {
        use std::time::{Duration, Instant};
        let _ad = Advert::new(4243, &txt(&[("fp", "fast-lookup")])).unwrap();
        let start = Instant::now();
        let mut port = None;
        let wait = Duration::from_secs(8);
        discover(wait, |mac| {
            if mac.fingerprint == "fast-lookup" {
                port = Some(mac.port);
            }
            port.is_none()
        })
        .unwrap();
        assert_eq!(port, Some(4243));
        assert!(
            start.elapsed() < wait,
            "a resolved device must not wait for the full browse window"
        );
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
