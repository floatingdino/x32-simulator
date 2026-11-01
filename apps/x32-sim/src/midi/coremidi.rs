//! Minimal CoreMIDI FFI (macOS): one client with a virtual destination (its read proc forwards
//! the packet bytes to a channel) and a virtual source of the same name (X057: transmit).

use std::ffi::{c_char, c_void, CString};
#[cfg(test)]
use std::sync::mpsc::Sender;

type OSStatus = i32;
type MIDIObjectRef = u32;
type CFStringRef = *const c_void;
type ReadProc = extern "C" fn(*const c_void, *mut c_void, *mut c_void);
const UTF8: u32 = 0x0800_0100;
/// Largest `MIDIPacket` payload sent at once (`MIDIPacket.length` is a u16).
const MAX_PACKET: usize = 16_384;

#[link(name = "CoreMIDI", kind = "framework")]
extern "C" {
    fn MIDIClientCreate(
        name: CFStringRef,
        notify: *const c_void,
        refcon: *mut c_void,
        out: *mut MIDIObjectRef,
    ) -> OSStatus;
    fn MIDIDestinationCreate(
        client: MIDIObjectRef,
        name: CFStringRef,
        read: ReadProc,
        refcon: *mut c_void,
        out: *mut MIDIObjectRef,
    ) -> OSStatus;
    fn MIDISourceCreate(
        client: MIDIObjectRef,
        name: CFStringRef,
        out: *mut MIDIObjectRef,
    ) -> OSStatus;
    fn MIDIReceived(src: MIDIObjectRef, list: *const c_void) -> OSStatus;
    fn MIDIPacketListInit(list: *mut c_void) -> *mut c_void;
    fn MIDIPacketListAdd(
        list: *mut c_void,
        list_size: usize,
        cur: *mut c_void,
        time: u64,
        n: usize,
        data: *const u8,
    ) -> *mut c_void;
    fn MIDIEndpointDispose(e: MIDIObjectRef) -> OSStatus;
    fn MIDIClientDispose(c: MIDIObjectRef) -> OSStatus;
}

#[cfg(test)]
#[link(name = "CoreMIDI", kind = "framework")]
extern "C" {
    fn MIDIOutputPortCreate(
        client: MIDIObjectRef,
        name: CFStringRef,
        out: *mut MIDIObjectRef,
    ) -> OSStatus;
    fn MIDIInputPortCreate(
        client: MIDIObjectRef,
        name: CFStringRef,
        read: ReadProc,
        refcon: *mut c_void,
        out: *mut MIDIObjectRef,
    ) -> OSStatus;
    fn MIDIPortConnectSource(
        port: MIDIObjectRef,
        src: MIDIObjectRef,
        conn_refcon: *mut c_void,
    ) -> OSStatus;
    fn MIDISend(port: MIDIObjectRef, dest: MIDIObjectRef, list: *const c_void) -> OSStatus;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringCreateWithCString(alloc: *const c_void, s: *const c_char, enc: u32) -> CFStringRef;
    fn CFRelease(cf: *const c_void);
}

fn cfstr(s: &str) -> CFStringRef {
    let c = CString::new(s).unwrap_or_default();
    // SAFETY: valid NUL-terminated UTF-8; the caller releases the result.
    unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), UTF8) }
}

fn check(what: &str, st: OSStatus) -> Result<(), String> {
    if st == 0 {
        Ok(())
    } else {
        Err(format!("CoreMIDI {what} failed: OSStatus {st}"))
    }
}

/// Walk a `MIDIPacketList` (`#pragma pack(4)`: `u32 numPackets`, then packets of
/// `u64 timeStamp, u16 length, u8 data[length]`; `MIDIPacketNext` aligns to 4 on arm64).
///
/// # Safety
/// `list` must point at a valid packet list.
pub(super) unsafe fn packet_bytes(list: *const u8, out: &mut Vec<u8>) {
    let n = (list as *const u32).read_unaligned();
    let mut p = list.add(4);
    for _ in 0..n {
        let len = (p.add(8) as *const u16).read_unaligned() as usize;
        let data = p.add(10);
        out.extend_from_slice(std::slice::from_raw_parts(data, len));
        let next = data.add(len);
        p = if cfg!(target_arch = "aarch64") {
            next.add(next.align_offset(4))
        } else {
            next
        };
    }
}

extern "C" fn read_proc(list: *const c_void, refcon: *mut c_void, _src: *mut c_void) {
    if list.is_null() || refcon.is_null() {
        return;
    }
    // SAFETY: refcon is the boxed callback owned by the Port (or test input), which disposes
    // the endpoint before freeing it; CoreMIDI passes a valid packet list.
    let f = unsafe { &*(refcon as *const Box<dyn Fn(Vec<u8>) + Send + Sync>) };
    let mut bytes = Vec::new();
    unsafe { packet_bytes(list as *const u8, &mut bytes) };
    if !bytes.is_empty() {
        f(bytes);
    }
}

type Callback = Box<dyn Fn(Vec<u8>) + Send + Sync>;

/// One packet list holding `bytes` (split into packets of at most [`MAX_PACKET`] bytes),
/// handed to `f`. Callers pass whole messages, so a split never cuts one in the middle except
/// for a SysEx longer than [`MAX_PACKET`] (CoreMIDI accepts SysEx continued across packets).
fn with_packet_list(bytes: &[u8], f: impl FnOnce(*const c_void) -> OSStatus) -> Result<(), String> {
    let size = bytes.len() + 64 * (bytes.len() / MAX_PACKET + 1) + 64;
    let mut buf = vec![0u64; size.div_ceil(8)]; // 8-aligned
                                                // SAFETY: `buf` is large enough for the header plus every packet header and payload.
    unsafe {
        let list = buf.as_mut_ptr().cast::<c_void>();
        let mut cur = MIDIPacketListInit(list);
        for chunk in bytes.chunks(MAX_PACKET) {
            cur = MIDIPacketListAdd(list, size, cur, 0, chunk.len(), chunk.as_ptr());
            if cur.is_null() {
                return Err("MIDIPacketListAdd: no room".into());
            }
        }
        check("send", f(list))
    }
}

/// A client plus its virtual destination (receive) and virtual source (transmit), both named
/// like the client.
pub struct Port {
    client: MIDIObjectRef,
    dest: MIDIObjectRef,
    source: MIDIObjectRef,
    rx: *mut Callback,
}

// SAFETY: the refs are plain ids usable from any thread (CoreMIDI is thread-safe); `rx` is
// only read by CoreMIDI's read proc and freed in Drop after the destination is disposed.
unsafe impl Send for Port {}
unsafe impl Sync for Port {}

impl Port {
    /// Create the client, the destination handing received bytes to `on_rx` (on CoreMIDI's
    /// thread: keep it short), and the source.
    pub fn create(
        name: &str,
        on_rx: impl Fn(Vec<u8>) + Send + Sync + 'static,
    ) -> Result<Port, String> {
        let cb: Callback = Box::new(on_rx);
        let rx = Box::into_raw(Box::new(cb));
        let mut p = Port {
            client: 0,
            dest: 0,
            source: 0,
            rx,
        };
        let n = cfstr(name);
        // SAFETY: valid out pointers; the CFString is released after use.
        let r = unsafe {
            check(
                "MIDIClientCreate",
                MIDIClientCreate(n, std::ptr::null(), std::ptr::null_mut(), &mut p.client),
            )
            .and_then(|_| {
                check(
                    "MIDIDestinationCreate",
                    MIDIDestinationCreate(p.client, n, read_proc, rx.cast(), &mut p.dest),
                )
            })
            .and_then(|_| {
                check(
                    "MIDISourceCreate",
                    MIDISourceCreate(p.client, n, &mut p.source),
                )
            })
        };
        unsafe { CFRelease(n) };
        r.map(|_| p)
    }

    /// Transmit `bytes` (complete messages) from the virtual source to every connected app.
    pub fn send(&self, bytes: &[u8]) -> Result<(), String> {
        if bytes.is_empty() {
            return Ok(());
        }
        // SAFETY: `source` is a live endpoint until Drop.
        with_packet_list(bytes, |l| unsafe { MIDIReceived(self.source, l) })
    }

    #[cfg(test)]
    pub fn endpoints(&self) -> (MIDIObjectRef, MIDIObjectRef) {
        (self.dest, self.source)
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        // SAFETY: refs created in `create`; after disposal no read proc runs.
        unsafe {
            if self.source != 0 {
                MIDIEndpointDispose(self.source);
            }
            if self.dest != 0 {
                MIDIEndpointDispose(self.dest);
            }
            if self.client != 0 {
                MIDIClientDispose(self.client);
            }
            drop(Box::from_raw(self.rx));
        }
    }
}

/// A second client for loopback tests: sends to a destination, listens to a source.
#[cfg(test)]
pub struct TestClient {
    client: MIDIObjectRef,
    out: MIDIObjectRef,
    rx: *mut Callback,
}

#[cfg(test)]
impl TestClient {
    /// Connect to `source`; everything it transmits is sent to `tx`.
    pub fn new(source: MIDIObjectRef, tx: Sender<Vec<u8>>) -> Result<TestClient, String> {
        let tx = std::sync::Mutex::new(tx);
        let cb: Callback = Box::new(move |b| {
            if let Ok(t) = tx.lock() {
                let _ = t.send(b);
            }
        });
        let rx = Box::into_raw(Box::new(cb));
        let mut c = TestClient {
            client: 0,
            out: 0,
            rx,
        };
        let n = cfstr("x32-sim midi test");
        let mut inp = 0;
        let r = unsafe {
            check(
                "MIDIClientCreate",
                MIDIClientCreate(n, std::ptr::null(), std::ptr::null_mut(), &mut c.client),
            )
            .and_then(|_| {
                check(
                    "MIDIOutputPortCreate",
                    MIDIOutputPortCreate(c.client, n, &mut c.out),
                )
            })
            .and_then(|_| {
                check(
                    "MIDIInputPortCreate",
                    MIDIInputPortCreate(c.client, n, read_proc, rx.cast(), &mut inp),
                )
            })
        };
        unsafe { CFRelease(n) };
        r?;
        unsafe {
            check(
                "MIDIPortConnectSource",
                MIDIPortConnectSource(inp, source, std::ptr::null_mut()),
            )?;
        }
        Ok(c)
    }

    /// Send `bytes` to `dest`.
    pub fn send(&self, dest: MIDIObjectRef, bytes: &[u8]) -> Result<(), String> {
        with_packet_list(bytes, |l| unsafe { MIDISend(self.out, dest, l) })
    }
}

#[cfg(test)]
impl Drop for TestClient {
    fn drop(&mut self) {
        unsafe {
            if self.client != 0 {
                MIDIClientDispose(self.client);
            }
            drop(Box::from_raw(self.rx));
        }
    }
}
