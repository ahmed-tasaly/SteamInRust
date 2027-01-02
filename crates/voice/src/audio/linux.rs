//! Microphones and speakers on Linux through PulseAudio (`libpulse-simple.so.0`
//! and `libpulse.so.0`, loaded at runtime so PulseAudio and PipeWire's
//! `pipewire-pulse` both work without extra build-time dependencies).

use super::{Device, Devices, OnFrame, Pull, Stream};
use crate::codec::{FRAME, SAMPLE_RATE};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const RTLD_LAZY: c_int = 1;
const RTLD_LOCAL: c_int = 0;

const PA_STREAM_PLAYBACK: c_int = 1;
const PA_STREAM_RECORD: c_int = 2;

#[cfg(target_endian = "little")]
const PA_SAMPLE_FLOAT32NE: c_int = 5;
#[cfg(target_endian = "big")]
const PA_SAMPLE_FLOAT32NE: c_int = 6;

const PA_CONTEXT_READY: c_int = 4;
const PA_CONTEXT_FAILED: c_int = 5;
const PA_CONTEXT_TERMINATED: c_int = 6;
const PA_OPERATION_DONE: c_int = 1;
const PA_OPERATION_CANCELLED: c_int = 2;

#[repr(C)]
struct PaSampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

#[repr(C)]
struct PaBufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

#[repr(C)]
struct PaInfoHead {
    name: *const c_char,
    index: u32,
    description: *const c_char,
}

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

unsafe fn load_sym<T>(handle: *mut c_void, name: &CStr) -> Option<T> {
    let ptr = unsafe { dlsym(handle, name.as_ptr()) };
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&ptr) })
    }
}

struct PulseSimpleApi {
    pa_simple_new: unsafe extern "C" fn(
        server: *const c_char,
        name: *const c_char,
        dir: c_int,
        dev: *const c_char,
        stream_name: *const c_char,
        ss: *const PaSampleSpec,
        map: *const c_void,
        attr: *const PaBufferAttr,
        error: *mut c_int,
    ) -> *mut c_void,
    pa_simple_free: unsafe extern "C" fn(s: *mut c_void),
    pa_simple_read: unsafe extern "C" fn(s: *mut c_void, data: *mut c_void, bytes: usize, error: *mut c_int) -> c_int,
    pa_simple_write: unsafe extern "C" fn(s: *mut c_void, data: *const c_void, bytes: usize, error: *mut c_int) -> c_int,
    pa_strerror: unsafe extern "C" fn(error: c_int) -> *const c_char,
}

unsafe impl Send for PulseSimpleApi {}
unsafe impl Sync for PulseSimpleApi {}

fn pulse_simple() -> Result<&'static PulseSimpleApi, String> {
    static API: OnceLock<Option<PulseSimpleApi>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let handle = dlopen(c"libpulse-simple.so.0".as_ptr(), RTLD_LAZY | RTLD_LOCAL);
        if handle.is_null() {
            return None;
        }
        Some(PulseSimpleApi {
            pa_simple_new: load_sym(handle, c"pa_simple_new")?,
            pa_simple_free: load_sym(handle, c"pa_simple_free")?,
            pa_simple_read: load_sym(handle, c"pa_simple_read")?,
            pa_simple_write: load_sym(handle, c"pa_simple_write")?,
            pa_strerror: load_sym(handle, c"pa_strerror")?,
        })
    })
    .as_ref()
    .ok_or_else(|| "PulseAudio (libpulse-simple.so.0) is not available".to_string())
}

struct PulseApi {
    pa_mainloop_new: unsafe extern "C" fn() -> *mut c_void,
    pa_mainloop_free: unsafe extern "C" fn(m: *mut c_void),
    pa_mainloop_get_api: unsafe extern "C" fn(m: *mut c_void) -> *mut c_void,
    pa_mainloop_iterate: unsafe extern "C" fn(m: *mut c_void, block: c_int, retval: *mut c_int) -> c_int,
    pa_context_new: unsafe extern "C" fn(mainloop: *mut c_void, name: *const c_char) -> *mut c_void,
    pa_context_unref: unsafe extern "C" fn(c: *mut c_void),
    pa_context_connect: unsafe extern "C" fn(c: *mut c_void, server: *const c_char, flags: c_int, api: *const c_void) -> c_int,
    pa_context_disconnect: unsafe extern "C" fn(c: *mut c_void),
    pa_context_get_state: unsafe extern "C" fn(c: *mut c_void) -> c_int,
    pa_context_get_sink_info_list: unsafe extern "C" fn(
        c: *mut c_void,
        cb: unsafe extern "C" fn(*mut c_void, *const PaInfoHead, c_int, *mut c_void),
        userdata: *mut c_void,
    ) -> *mut c_void,
    pa_context_get_source_info_list: unsafe extern "C" fn(
        c: *mut c_void,
        cb: unsafe extern "C" fn(*mut c_void, *const PaInfoHead, c_int, *mut c_void),
        userdata: *mut c_void,
    ) -> *mut c_void,
    pa_operation_get_state: unsafe extern "C" fn(o: *mut c_void) -> c_int,
    pa_operation_unref: unsafe extern "C" fn(o: *mut c_void),
}

unsafe impl Send for PulseApi {}
unsafe impl Sync for PulseApi {}

fn pulse() -> Result<&'static PulseApi, String> {
    static API: OnceLock<Option<PulseApi>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let handle = dlopen(c"libpulse.so.0".as_ptr(), RTLD_LAZY | RTLD_LOCAL);
        if handle.is_null() {
            return None;
        }
        Some(PulseApi {
            pa_mainloop_new: load_sym(handle, c"pa_mainloop_new")?,
            pa_mainloop_free: load_sym(handle, c"pa_mainloop_free")?,
            pa_mainloop_get_api: load_sym(handle, c"pa_mainloop_get_api")?,
            pa_mainloop_iterate: load_sym(handle, c"pa_mainloop_iterate")?,
            pa_context_new: load_sym(handle, c"pa_context_new")?,
            pa_context_unref: load_sym(handle, c"pa_context_unref")?,
            pa_context_connect: load_sym(handle, c"pa_context_connect")?,
            pa_context_disconnect: load_sym(handle, c"pa_context_disconnect")?,
            pa_context_get_state: load_sym(handle, c"pa_context_get_state")?,
            pa_context_get_sink_info_list: load_sym(handle, c"pa_context_get_sink_info_list")?,
            pa_context_get_source_info_list: load_sym(handle, c"pa_context_get_source_info_list")?,
            pa_operation_get_state: load_sym(handle, c"pa_operation_get_state")?,
            pa_operation_unref: load_sym(handle, c"pa_operation_unref")?,
        })
    })
    .as_ref()
    .ok_or_else(|| "PulseAudio (libpulse.so.0) is not available".to_string())
}

struct EnumState {
    devices: Vec<Device>,
    skip_monitors: bool,
    done: bool,
}

unsafe extern "C" fn info_cb(_ctx: *mut c_void, info: *const PaInfoHead, eol: c_int, userdata: *mut c_void) {
    let state = unsafe { &mut *(userdata as *mut EnumState) };
    if eol != 0 {
        state.done = true;
        return;
    }
    if info.is_null() {
        return;
    }
    let head = unsafe { &*info };
    if head.name.is_null() {
        return;
    }
    let id = unsafe { CStr::from_ptr(head.name) }.to_string_lossy().into_owned();
    if state.skip_monitors && id.ends_with(".monitor") {
        return;
    }
    let name = if head.description.is_null() {
        id.clone()
    } else {
        let d = unsafe { CStr::from_ptr(head.description) }.to_string_lossy().into_owned();
        if d.is_empty() { id.clone() } else { d }
    };
    state.devices.push(Device { id, name });
}

fn wait_op(api: &PulseApi, mainloop: *mut c_void, op: *mut c_void, state: &EnumState, deadline: Instant) {
    if op.is_null() {
        return;
    }
    while !state.done && Instant::now() < deadline {
        let op_state = unsafe { (api.pa_operation_get_state)(op) };
        if op_state == PA_OPERATION_DONE || op_state == PA_OPERATION_CANCELLED {
            break;
        }
        if unsafe { (api.pa_mainloop_iterate)(mainloop, 1, null_mut()) } < 0 {
            break;
        }
    }
    unsafe { (api.pa_operation_unref)(op) };
}

pub fn devices() -> Result<Devices, String> {
    let api = pulse()?;
    let mainloop = unsafe { (api.pa_mainloop_new)() };
    if mainloop.is_null() {
        return Err("couldn't create PulseAudio mainloop".into());
    }
    let ml_api = unsafe { (api.pa_mainloop_get_api)(mainloop) };
    let ctx = unsafe { (api.pa_context_new)(ml_api, c"SteamInRust".as_ptr()) };
    if ctx.is_null() {
        unsafe { (api.pa_mainloop_free)(mainloop) };
        return Err("couldn't create PulseAudio context".into());
    }
    if unsafe { (api.pa_context_connect)(ctx, null(), 0, null()) } < 0 {
        unsafe {
            (api.pa_context_unref)(ctx);
            (api.pa_mainloop_free)(mainloop);
        }
        return Err("couldn't connect to PulseAudio".into());
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let st = unsafe { (api.pa_context_get_state)(ctx) };
        if st == PA_CONTEXT_READY {
            break;
        }
        if st == PA_CONTEXT_FAILED || st == PA_CONTEXT_TERMINATED || Instant::now() >= deadline {
            unsafe {
                (api.pa_context_disconnect)(ctx);
                (api.pa_context_unref)(ctx);
                (api.pa_mainloop_free)(mainloop);
            }
            return Err("PulseAudio context failed to become ready".into());
        }
        if unsafe { (api.pa_mainloop_iterate)(mainloop, 1, null_mut()) } < 0 {
            break;
        }
    }

    let mut inputs = EnumState { devices: Vec::new(), skip_monitors: true, done: false };
    let op_in = unsafe { (api.pa_context_get_source_info_list)(ctx, info_cb, (&raw mut inputs).cast()) };
    wait_op(api, mainloop, op_in, &inputs, deadline);

    let mut outputs = EnumState { devices: Vec::new(), skip_monitors: false, done: false };
    let op_out = unsafe { (api.pa_context_get_sink_info_list)(ctx, info_cb, (&raw mut outputs).cast()) };
    wait_op(api, mainloop, op_out, &outputs, deadline);

    unsafe {
        (api.pa_context_disconnect)(ctx);
        (api.pa_context_unref)(ctx);
        (api.pa_mainloop_free)(mainloop);
    }

    Ok(Devices { inputs: inputs.devices, outputs: outputs.devices })
}

struct LinuxStream {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Stream for LinuxStream {}

impl Drop for LinuxStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn pa_error_text(api: &PulseSimpleApi, code: c_int) -> String {
    let ptr = unsafe { (api.pa_strerror)(code) };
    if ptr.is_null() {
        format!("PulseAudio error {code}")
    } else {
        unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned()
    }
}

fn open_pa_simple(api: &PulseSimpleApi, dir: c_int, device: Option<&str>, stream_name: &CStr) -> Result<*mut c_void, String> {
    let dev_c = device.filter(|d| !d.is_empty()).and_then(|d| CString::new(d).ok());
    let dev_ptr = dev_c.as_ref().map_or(null(), |c| c.as_ptr());
    let frame_bytes = (FRAME * std::mem::size_of::<f32>()) as u32;
    let ss = PaSampleSpec { format: PA_SAMPLE_FLOAT32NE, rate: SAMPLE_RATE, channels: 1 };
    let attr = if dir == PA_STREAM_RECORD {
        PaBufferAttr { maxlength: u32::MAX, tlength: u32::MAX, prebuf: u32::MAX, minreq: u32::MAX, fragsize: frame_bytes }
    } else {
        PaBufferAttr { maxlength: u32::MAX, tlength: frame_bytes * 3, prebuf: frame_bytes, minreq: frame_bytes, fragsize: u32::MAX }
    };
    let mut err: c_int = 0;
    let handle = unsafe {
        (api.pa_simple_new)(
            null(),
            c"SteamInRust".as_ptr(),
            dir,
            dev_ptr,
            stream_name.as_ptr(),
            &ss,
            null(),
            &attr,
            &mut err,
        )
    };
    if handle.is_null() {
        Err(pa_error_text(api, err))
    } else {
        Ok(handle)
    }
}

pub fn open_input(device: Option<&str>, mut on_frame: OnFrame) -> Result<Box<dyn Stream>, String> {
    let api = pulse_simple()?;
    let device = device.map(str::to_owned);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = stop.clone();
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);

    let thread = std::thread::Builder::new()
        .name("voice-in".into())
        .spawn(move || {
            let handle = match open_pa_simple(api, PA_STREAM_RECORD, device.as_deref(), c"Voice Input") {
                Ok(h) => {
                    let _ = ready_tx.send(Ok(()));
                    h
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            let mut buf = [0f32; FRAME];
            let byte_len = std::mem::size_of_val(&buf);
            while !stop_thread.load(Ordering::Relaxed) {
                let mut err: c_int = 0;
                let rc = unsafe { (api.pa_simple_read)(handle, buf.as_mut_ptr().cast(), byte_len, &mut err) };
                if rc < 0 {
                    tracing::warn!("voice: PulseAudio read failed: {}", pa_error_text(api, err));
                    break;
                }
                on_frame(&buf);
            }
            unsafe { (api.pa_simple_free)(handle) };
        })
        .map_err(|e| format!("couldn't start voice input thread: {e}"))?;

    match ready_rx.recv() {
        Ok(Ok(())) => Ok(Box::new(LinuxStream { stop, thread: Some(thread) })),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => {
            let _ = thread.join();
            Err("voice input thread exited before starting".into())
        }
    }
}

pub fn open_output(device: Option<&str>, mut pull: Pull) -> Result<Box<dyn Stream>, String> {
    let api = pulse_simple()?;
    let device = device.map(str::to_owned);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = stop.clone();
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);

    let thread = std::thread::Builder::new()
        .name("voice-out".into())
        .spawn(move || {
            let handle = match open_pa_simple(api, PA_STREAM_PLAYBACK, device.as_deref(), c"Voice Output") {
                Ok(h) => {
                    let _ = ready_tx.send(Ok(()));
                    h
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            let mut buf = [0f32; FRAME];
            let byte_len = std::mem::size_of_val(&buf);
            while !stop_thread.load(Ordering::Relaxed) {
                buf.fill(0.0);
                pull(&mut buf);
                let mut err: c_int = 0;
                let rc = unsafe { (api.pa_simple_write)(handle, buf.as_ptr().cast(), byte_len, &mut err) };
                if rc < 0 {
                    tracing::warn!("voice: PulseAudio write failed: {}", pa_error_text(api, err));
                    break;
                }
            }
            unsafe { (api.pa_simple_free)(handle) };
        })
        .map_err(|e| format!("couldn't start voice output thread: {e}"))?;

    match ready_rx.recv() {
        Ok(Ok(())) => Ok(Box::new(LinuxStream { stop, thread: Some(thread) })),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => {
            let _ = thread.join();
            Err("voice output thread exited before starting".into())
        }
    }
}
