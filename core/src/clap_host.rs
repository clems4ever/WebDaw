//! CLAP plugin hosting.
//!
//! Plugins appear as device kinds named `clap:<plugin id>`. Their automatable parameters become ordinary
//! device params, so commands, automation, describe and the UI treat them like built-in devices.
//!
//! Scope: Linux `.clap` shared objects, 32-bit float processing, the main stereo (or mono) port
//! pair, an optional second input port fed with the sidechain key, note events in the CLAP
//! dialect, parameter events, latency reporting, saved state and the plugin's own preset files.
//! Plugin GUIs are not supported.
//!
//! Patches: a plugin's presets ("patches" here, to keep them apart from the built-in devices'
//! param presets) are found through its preset discovery factory and loaded with its
//! preset-load extension. Loading one saves the plugin's state into the project folder
//! (`plugin-state/<hash>.bin`, plus the param values it produced as `<hash>.json`); the device
//! refers to that file, so a project keeps sounding the same when the patch library moves.
//! When a device is created the state is loaded first and only the params that differ from
//! what the plugin then reports are sent, so a patch is never flattened by stored defaults.
//!
//! Isolation: when a host executable is configured (`use_sandbox`, which `daw serve` and
//! `daw render` do by default), plugin code never runs in the server process. Each plugin file
//! is scanned by a `daw plugin-scan` child and each device instance lives in its own
//! `daw plugin-host` child, fed audio and events over a Unix socket. A plugin that crashes or
//! hangs is bypassed (effects pass audio through, instruments go silent) and is started again
//! the next time the transport is reset. Set DAW_CLAP_INPROCESS=1 to load plugins directly
//! into the server instead (slightly faster, no protection).
//!
//! CLAP distinguishes a main thread from an audio thread. This host has no dedicated main
//! thread: lifecycle calls happen on whichever thread syncs the engine, and `process` on a
//! worker. No two calls into one plugin instance ever overlap (instances are owned by one track
//! and reached through `&mut`), which is the property plugins actually depend on.

use crate::devices::{DeviceSpec, ParamSpec};
use crate::dsp::Frame;
use crate::effects::{Effect, FxCtx};
use crate::instruments::Instrument;
use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::*;
use clap_sys::ext::audio_ports::*;
use clap_sys::ext::latency::*;
use clap_sys::ext::log::*;
use clap_sys::ext::params::*;
use clap_sys::ext::preset_load::*;
use clap_sys::ext::state::*;
use clap_sys::ext::thread_check::*;
use clap_sys::factory::plugin_factory::*;
use clap_sys::factory::preset_discovery::*;
use clap_sys::host::clap_host;
use clap_sys::plugin::clap_plugin;
use clap_sys::process::*;
use clap_sys::stream::*;
use clap_sys::version::CLAP_VERSION;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::OnceLock;

const MAX_FRAMES: usize = 4096;
/// Largest plugin state accepted (patches that embed wavetables run to several MB).
const MAX_STATE: usize = 256 << 20;
/// Folder inside a project that holds saved plugin states.
pub const STATE_DIR: &str = "plugin-state";

struct ParamMap {
    name: &'static str,
    id: u32,
}

pub struct PluginInfo {
    pub kind: &'static str,
    pub name: String,
    pub vendor: String,
    pub path: PathBuf,
    pub spec: &'static DeviceSpec,
    id: CString,
    factory: *const clap_plugin_factory,
    params: Vec<ParamMap>,
}

unsafe impl Send for PluginInfo {}
unsafe impl Sync for PluginInfo {}

static CATALOG: OnceLock<Vec<PluginInfo>> = OnceLock::new();
static HOST_EXE: OnceLock<PathBuf> = OnceLock::new();

/// Run plugins in child processes of `exe` (the `daw` binary). Call before the first scan.
pub fn use_sandbox(exe: PathBuf) {
    let _ = HOST_EXE.set(exe);
}

pub fn sandboxed() -> bool {
    HOST_EXE.get().is_some()
}
static EXTRA_DIRS: OnceLock<Vec<PathBuf>> = OnceLock::new();

/// Add directories to scan (e.g. `<project>/plugins`). Only effective before the first scan.
pub fn add_search_dirs(dirs: Vec<PathBuf>) {
    let _ = EXTRA_DIRS.set(dirs);
}

pub fn search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(p) = std::env::var("CLAP_PATH") {
        dirs.extend(p.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    }
    if let Some(extra) = EXTRA_DIRS.get() {
        dirs.extend(extra.iter().cloned());
    }
    if let Ok(p) = std::env::var("DAW_CLAP_DIRS") {
        dirs.extend(p.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    }
    if let Ok(home) = std::env::var("HOME") {
        dirs.push(Path::new(&home).join(".clap"));
    }
    dirs.push(PathBuf::from("/usr/lib/clap"));
    dirs.push(PathBuf::from("/usr/local/lib/clap"));
    dirs
}

/// All plugins found on this machine. The scan runs once, on first use.
pub fn plugins() -> &'static [PluginInfo] {
    CATALOG.get_or_init(scan)
}

pub fn find(kind: &str) -> Option<&'static PluginInfo> {
    plugins().iter().find(|p| p.kind == kind)
}

pub fn spec(kind: &str) -> Option<&'static DeviceSpec> {
    find(kind).map(|p| p.spec)
}

/// Short name used to build device ids ("clap:com.vendor.super-synth" -> "super-synth").
pub fn short_name(kind: &str) -> String {
    match find(kind) {
        Some(p) => crate::model::slugify(&p.name),
        None => crate::model::slugify(kind),
    }
}

fn collect_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            if depth < 4 {
                collect_files(&p, depth + 1, out);
            }
        } else if p.extension().map(|e| e == "clap").unwrap_or(false) {
            out.push(p);
        }
    }
}

fn scan() -> Vec<PluginInfo> {
    let mut files = Vec::new();
    for d in search_dirs() {
        collect_files(&d, 0, &mut files);
    }
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<PluginInfo> = Vec::new();
    for f in files {
        let canon = f.canonicalize().unwrap_or(f.clone());
        if !seen.insert(canon.clone()) {
            continue;
        }
        let scanned = match HOST_EXE.get() {
            Some(exe) => scan_in_child(exe, &canon),
            None => unsafe { scan_file(&canon) },
        };
        match scanned {
            Ok(list) => {
                for p in list {
                    if !out.iter().any(|o| o.kind == p.kind) {
                        out.push(p);
                    }
                }
            }
            Err(e) => eprintln!("clap: skipping {}: {e}", canon.display()),
        }
    }
    out
}

unsafe fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

fn chars_to_string(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// Load a plugin file and initialise its entry point, once per process.
unsafe fn open_entry(path: &Path) -> Result<&'static clap_plugin_entry, String> {
    static OPEN: std::sync::Mutex<Vec<(PathBuf, usize)>> = std::sync::Mutex::new(Vec::new());
    let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, e)) = open.iter().find(|(p, _)| p == path) {
        return Ok(&*(*e as *const clap_plugin_entry));
    }
    let lib = libloading::Library::new(path).map_err(|e| e.to_string())?;
    // The library stays loaded for the life of the process: plugin code and descriptors live in it.
    let lib: &'static libloading::Library = Box::leak(Box::new(lib));
    let entry: *const clap_plugin_entry = *lib.get::<*const clap_plugin_entry>(b"clap_entry\0").map_err(|e| e.to_string())?;
    if entry.is_null() {
        return Err("null clap_entry".into());
    }
    let cpath = CString::new(path.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
    if !((*entry).init.ok_or("no init")?)(cpath.as_ptr()) {
        return Err("entry init failed".into());
    }
    open.push((path.to_path_buf(), entry as usize));
    Ok(&*entry)
}

unsafe fn scan_file(path: &Path) -> Result<Vec<PluginInfo>, String> {
    let entry = open_entry(path)?;
    let factory = (entry.get_factory.ok_or("no get_factory")?)(CLAP_PLUGIN_FACTORY_ID.as_ptr()) as *const clap_plugin_factory;
    if factory.is_null() {
        return Err("no plugin factory".into());
    }
    let count = ((*factory).get_plugin_count.ok_or("no get_plugin_count")?)(factory);
    let mut out = Vec::new();
    for i in 0..count {
        let desc = ((*factory).get_plugin_descriptor.ok_or("no get_plugin_descriptor")?)(factory, i);
        if desc.is_null() || (*desc).id.is_null() {
            continue;
        }
        let id = CStr::from_ptr((*desc).id).to_owned();
        let name = cstr((*desc).name);
        let mut features = Vec::new();
        let mut f = (*desc).features;
        while !f.is_null() && !(*f).is_null() {
            features.push(cstr(*f));
            f = f.add(1);
        }
        let instrument = features.iter().any(|f| f == "instrument");
        let kind = leak(format!("clap:{}", id.to_string_lossy()));
        // Instantiate once to read the parameter list.
        let (specs, params) = match Raw::create(factory, &id) {
            Ok(raw) => read_params(&raw),
            Err(e) => {
                eprintln!("clap: {kind}: {e}");
                continue;
            }
        };
        let desc_text = {
            let d = cstr((*desc).description);
            let vendor = cstr((*desc).vendor);
            let mut s = format!("CLAP plugin \"{name}\"");
            if !vendor.is_empty() {
                s.push_str(&format!(" by {vendor}"));
            }
            if !d.is_empty() {
                s.push_str(&format!(". {d}"));
            }
            s
        };
        let spec: &'static DeviceSpec = Box::leak(Box::new(DeviceSpec { kind, instrument, desc: leak(desc_text), params: specs, presets: vec![] }));
        out.push(PluginInfo { kind, name, vendor: cstr((*desc).vendor), path: path.to_path_buf(), spec, id, factory, params });
    }
    Ok(out)
}

unsafe fn read_params(raw: &Raw) -> (Vec<ParamSpec>, Vec<ParamMap>) {
    let mut specs = Vec::new();
    let mut maps = Vec::new();
    let ext = raw.params;
    if ext.is_null() {
        return (specs, maps);
    }
    let (Some(count), Some(get_info)) = ((*ext).count, (*ext).get_info) else { return (specs, maps) };
    let mut used: Vec<String> = Vec::new();
    for i in 0..count(raw.plugin) {
        let mut info: clap_param_info = std::mem::zeroed();
        if !get_info(raw.plugin, i, &mut info) {
            continue;
        }
        if info.flags & (CLAP_PARAM_IS_HIDDEN | CLAP_PARAM_IS_READONLY) != 0 {
            continue;
        }
        if !(info.min_value.is_finite() && info.max_value.is_finite() && info.max_value >= info.min_value) {
            continue;
        }
        let label = chars_to_string(&info.name);
        let module = chars_to_string(&info.module);
        let mut slug = crate::model::slugify(&label).replace('-', "_");
        if slug.is_empty() {
            slug = format!("param_{}", info.id);
        }
        if used.contains(&slug) {
            let m = crate::model::slugify(&module).replace(['-', '/'], "_");
            slug = if m.is_empty() { format!("{slug}_{}", info.id) } else { format!("{m}_{slug}") };
            if used.contains(&slug) {
                slug = format!("{slug}_{}", info.id);
            }
        }
        used.push(slug.clone());
        let name = leak(slug);
        // Stepped params starting at zero with few steps become enums labelled by the plugin.
        let mut options: Vec<&'static str> = Vec::new();
        let stepped = info.flags & CLAP_PARAM_IS_STEPPED != 0;
        let steps = (info.max_value - info.min_value).round() as i64;
        if stepped && info.min_value == 0.0 && (1..=32).contains(&steps) {
            if let Some(to_text) = (*ext).value_to_text {
                for v in 0..=steps {
                    let mut buf = [0 as c_char; 128];
                    if to_text(raw.plugin, info.id, v as f64, buf.as_mut_ptr(), buf.len() as u32) {
                        options.push(leak(chars_to_string(&buf)));
                    }
                }
                let distinct: std::collections::HashSet<&&str> = options.iter().collect();
                if options.len() != (steps + 1) as usize || distinct.len() != options.len() || options.iter().any(|o| o.is_empty() || o.parse::<f64>().is_ok()) {
                    options.clear();
                }
            }
        }
        let desc = leak(if module.is_empty() { label.clone() } else { format!("{label} ({module})") });
        // The default is the value the plugin starts with, not the one it declares: some
        // plugins (Surge XT) declare 0 for every param, and a new device filled with declared
        // defaults would then silence them.
        let mut default = info.default_value;
        if let Some(get_value) = (*ext).get_value {
            let mut v = 0.0;
            if get_value(raw.plugin, info.id, &mut v) && v.is_finite() {
                default = v;
            }
        }
        specs.push(ParamSpec { name, min: info.min_value, max: info.max_value, default: default.clamp(info.min_value, info.max_value), unit: "", options, desc });
        maps.push(ParamMap { name, id: info.id });
    }
    (specs, maps)
}

// ---------------------------------------------------------------------- host

thread_local! {
    static IN_PROCESS: Cell<bool> = const { Cell::new(false) };
}

struct HostBox(clap_host);
unsafe impl Sync for HostBox {}

unsafe extern "C" fn host_get_extension(_h: *const clap_host, id: *const c_char) -> *const c_void {
    if id.is_null() {
        return ptr::null();
    }
    let id = CStr::from_ptr(id);
    if id == CLAP_EXT_THREAD_CHECK {
        return &THREAD_CHECK as *const _ as *const c_void;
    }
    if id == CLAP_EXT_LOG {
        return &LOG as *const _ as *const c_void;
    }
    if id == CLAP_EXT_PARAMS {
        return &HOST_PARAMS as *const _ as *const c_void;
    }
    if id == CLAP_EXT_LATENCY {
        return &HOST_LATENCY as *const _ as *const c_void;
    }
    if id == CLAP_EXT_PRESET_LOAD || id == CLAP_EXT_PRESET_LOAD_COMPAT {
        return &HOST_PRESET_LOAD as *const _ as *const c_void;
    }
    ptr::null()
}

unsafe extern "C" fn host_preset_error(_h: *const clap_host, _kind: clap_preset_discovery_location_kind, location: *const c_char, _key: *const c_char, _os_error: i32, msg: *const c_char) {
    eprintln!("clap plugin: cannot load {}: {}", cstr(location), cstr(msg));
}
unsafe extern "C" fn host_preset_loaded(_h: *const clap_host, _kind: clap_preset_discovery_location_kind, _location: *const c_char, _key: *const c_char) {}
static HOST_PRESET_LOAD: clap_host_preset_load = clap_host_preset_load { on_error: Some(host_preset_error), loaded: Some(host_preset_loaded) };

struct ReadCursor {
    data: *const u8,
    len: usize,
    pos: usize,
}

unsafe extern "C" fn stream_read(s: *const clap_istream, buf: *mut c_void, size: u64) -> i64 {
    let c = &mut *((*s).ctx as *mut ReadCursor);
    let n = (c.len - c.pos).min(size as usize);
    ptr::copy_nonoverlapping(c.data.add(c.pos), buf as *mut u8, n);
    c.pos += n;
    n as i64
}

unsafe extern "C" fn stream_write(s: *const clap_ostream, buf: *const c_void, size: u64) -> i64 {
    let v = &mut *((*s).ctx as *mut Vec<u8>);
    if v.len() as u64 + size > MAX_STATE as u64 {
        return -1;
    }
    v.extend_from_slice(std::slice::from_raw_parts(buf as *const u8, size as usize));
    size as i64
}

unsafe extern "C" fn host_noop(_h: *const clap_host) {}
unsafe extern "C" fn host_is_main(_h: *const clap_host) -> bool {
    !IN_PROCESS.with(|c| c.get())
}
unsafe extern "C" fn host_is_audio(_h: *const clap_host) -> bool {
    IN_PROCESS.with(|c| c.get())
}
unsafe extern "C" fn host_log(_h: *const clap_host, severity: clap_log_severity, msg: *const c_char) {
    if severity >= CLAP_LOG_WARNING {
        eprintln!("clap plugin: {}", cstr(msg));
    }
}
unsafe extern "C" fn host_params_rescan(_h: *const clap_host, _flags: clap_param_rescan_flags) {}
unsafe extern "C" fn host_params_clear(_h: *const clap_host, _id: u32, _flags: clap_param_clear_flags) {}

static THREAD_CHECK: clap_host_thread_check = clap_host_thread_check { is_main_thread: Some(host_is_main), is_audio_thread: Some(host_is_audio) };
static LOG: clap_host_log = clap_host_log { log: Some(host_log) };
static HOST_PARAMS: clap_host_params = clap_host_params { rescan: Some(host_params_rescan), clear: Some(host_params_clear), request_flush: Some(host_noop) };
static HOST_LATENCY: clap_host_latency = clap_host_latency { changed: Some(host_noop) };

static HOST: HostBox = HostBox(clap_host {
    clap_version: CLAP_VERSION,
    host_data: ptr::null_mut(),
    name: c"Web DAW".as_ptr(),
    vendor: c"Web DAW".as_ptr(),
    url: c"".as_ptr(),
    version: c"0.1.0".as_ptr(),
    get_extension: Some(host_get_extension),
    request_restart: Some(host_noop),
    request_process: Some(host_noop),
    request_callback: Some(host_noop),
});

/// Owns one created + initialised plugin; destroys it on drop.
struct Raw {
    plugin: *const clap_plugin,
    params: *const clap_plugin_params,
    active: bool,
    processing: bool,
}

impl Raw {
    unsafe fn create(factory: *const clap_plugin_factory, id: &CStr) -> Result<Raw, String> {
        let create = (*factory).create_plugin.ok_or("factory has no create_plugin")?;
        let plugin = create(factory, &HOST.0, id.as_ptr());
        if plugin.is_null() {
            return Err("create_plugin returned null".into());
        }
        let mut raw = Raw { plugin, params: ptr::null(), active: false, processing: false };
        let ok = match (*plugin).init {
            Some(init) => init(plugin),
            None => false,
        };
        if !ok {
            return Err("plugin init failed".into());
        }
        raw.params = raw.ext(CLAP_EXT_PARAMS) as *const clap_plugin_params;
        Ok(raw)
    }

    unsafe fn ext(&self, id: &CStr) -> *const c_void {
        match (*self.plugin).get_extension {
            Some(f) => f(self.plugin, id.as_ptr()),
            None => ptr::null(),
        }
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        unsafe {
            let p = self.plugin;
            if self.processing {
                if let Some(f) = (*p).stop_processing {
                    // stop_processing belongs to the audio thread
                    IN_PROCESS.with(|c| c.set(true));
                    f(p);
                    IN_PROCESS.with(|c| c.set(false));
                }
            }
            if self.active {
                if let Some(f) = (*p).deactivate {
                    f(p);
                }
            }
            if let Some(f) = (*p).destroy {
                f(p);
            }
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
union Ev {
    header: clap_event_header,
    note: clap_event_note,
    param: clap_event_param_value,
}

unsafe extern "C" fn in_size(list: *const clap_input_events) -> u32 {
    (*((*list).ctx as *const Vec<Ev>)).len() as u32
}
unsafe extern "C" fn in_get(list: *const clap_input_events, index: u32) -> *const clap_event_header {
    let v = &*((*list).ctx as *const Vec<Ev>);
    match v.get(index as usize) {
        Some(e) => e as *const Ev as *const clap_event_header,
        None => ptr::null(),
    }
}
unsafe extern "C" fn out_push(_list: *const clap_output_events, _e: *const clap_event_header) -> bool {
    true
}

struct Port {
    bufs: Vec<Vec<f32>>,
    ptrs: Vec<*mut f32>,
}

impl Port {
    fn new(channels: usize) -> Port {
        let mut bufs = vec![vec![0f32; MAX_FRAMES]; channels];
        let ptrs = bufs.iter_mut().map(|b| b.as_mut_ptr()).collect();
        Port { bufs, ptrs }
    }
}

pub struct ClapInstance {
    raw: Raw,
    info: &'static PluginInfo,
    /// The plugin's value for each entry of `info.params`: read from it at creation and after
    /// a state or patch load, then the last value sent. Only changes are sent.
    sent: Vec<f64>,
    index: HashMap<&'static str, usize>,
    ids: HashMap<u32, usize>,
    events: Vec<Ev>,
    ins: Vec<Port>,
    outs: Vec<Port>,
    latency: usize,
    held: [bool; 128],
    tempo: f64,
    steady: i64,
    failed: bool,
}

// A plugin instance is only ever driven through `&mut self` by the track that owns it.
unsafe impl Send for ClapInstance {}
unsafe impl Sync for ClapInstance {}

unsafe fn read_ports(raw: &Raw, is_input: bool, fallback: usize) -> Vec<Port> {
    let ext = raw.ext(CLAP_EXT_AUDIO_PORTS) as *const clap_plugin_audio_ports;
    if ext.is_null() {
        return (0..fallback).map(|_| Port::new(2)).collect();
    }
    let (Some(count), Some(get)) = ((*ext).count, (*ext).get) else { return vec![] };
    let mut ports = Vec::new();
    for i in 0..count(raw.plugin, is_input) {
        let mut info: clap_audio_port_info = std::mem::zeroed();
        let ch = if get(raw.plugin, i, is_input, &mut info) { info.channel_count as usize } else { 2 };
        ports.push(Port::new(ch.min(16)));
    }
    ports
}

impl ClapInstance {
    pub fn new(kind: &str, sr: f64) -> Result<ClapInstance, String> {
        let info = find(kind).ok_or_else(|| format!("CLAP plugin {kind} is not installed"))?;
        Self::from_info(info, sr)
    }

    fn from_info(info: &'static PluginInfo, sr: f64) -> Result<ClapInstance, String> {
        let kind = info.kind;
        if info.factory.is_null() {
            return Err(format!("{kind} is only loaded in plugin host processes"));
        }
        unsafe {
            let mut raw = Raw::create(info.factory, &info.id)?;
            let ins = read_ports(&raw, true, if info.spec.instrument { 0 } else { 1 });
            let outs = read_ports(&raw, false, 1);
            if outs.is_empty() || outs[0].bufs.is_empty() {
                return Err(format!("{kind} has no audio output"));
            }
            let activate = (*raw.plugin).activate.ok_or("plugin has no activate")?;
            if !activate(raw.plugin, sr, 1, MAX_FRAMES as u32) {
                return Err(format!("{kind} failed to activate at {sr} Hz"));
            }
            raw.active = true;
            let lat = raw.ext(CLAP_EXT_LATENCY) as *const clap_plugin_latency;
            let latency = if lat.is_null() { 0 } else { (*lat).get.map(|f| f(raw.plugin) as usize).unwrap_or(0) };
            let index = info.params.iter().enumerate().map(|(i, p)| (p.name, i)).collect();
            let ids = info.params.iter().enumerate().map(|(i, p)| (p.id, i)).collect();
            let mut inst = ClapInstance { raw, info, sent: vec![], index, ids, events: Vec::with_capacity(256), ins, outs, latency, held: [false; 128], tempo: 120.0, steady: 0, failed: false };
            inst.sent = inst.read_values();
            Ok(inst)
        }
    }

    /// What the plugin reports for each entry of `info.params` (NaN where it will not say).
    fn read_values(&self) -> Vec<f64> {
        let get = if self.raw.params.is_null() { None } else { unsafe { (*self.raw.params).get_value } };
        self.info
            .params
            .iter()
            .map(|p| {
                let mut v = 0.0;
                match get {
                    Some(g) if unsafe { g(self.raw.plugin, p.id, &mut v) } => v,
                    _ => f64::NAN,
                }
            })
            .collect()
    }

    /// Restore a state saved by `save_state`. Param values are re-read afterwards, so the
    /// params sent next are only the ones that differ from the restored state.
    pub fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        unsafe {
            let ext = self.raw.ext(CLAP_EXT_STATE) as *const clap_plugin_state;
            let load = if ext.is_null() { None } else { (*ext).load };
            let load = load.ok_or_else(|| format!("{} cannot restore a saved state", self.info.kind))?;
            let mut cur = ReadCursor { data: bytes.as_ptr(), len: bytes.len(), pos: 0 };
            let stream = clap_istream { ctx: &mut cur as *mut ReadCursor as *mut c_void, read: Some(stream_read) };
            if !load(self.raw.plugin, &stream) {
                return Err(format!("{} rejected the saved state", self.info.kind));
            }
        }
        self.sent = self.read_values();
        Ok(())
    }

    pub fn save_state(&self) -> Result<Vec<u8>, String> {
        unsafe {
            let ext = self.raw.ext(CLAP_EXT_STATE) as *const clap_plugin_state;
            let save = if ext.is_null() { None } else { (*ext).save };
            let save = save.ok_or_else(|| format!("{} cannot save its state", self.info.kind))?;
            let mut out: Vec<u8> = Vec::new();
            let stream = clap_ostream { ctx: &mut out as *mut Vec<u8> as *mut c_void, write: Some(stream_write) };
            if !save(self.raw.plugin, &stream) {
                return Err(format!("{} failed to save its state", self.info.kind));
            }
            Ok(out)
        }
    }

    /// Have the plugin load one of its own preset files.
    pub fn load_preset_file(&mut self, file: &Path) -> Result<(), String> {
        use std::os::unix::ffi::OsStrExt;
        unsafe {
            let mut ext = self.raw.ext(CLAP_EXT_PRESET_LOAD) as *const clap_plugin_preset_load;
            if ext.is_null() {
                ext = self.raw.ext(CLAP_EXT_PRESET_LOAD_COMPAT) as *const clap_plugin_preset_load;
            }
            let from = if ext.is_null() { None } else { (*ext).from_location };
            let from = from.ok_or_else(|| format!("{} cannot load preset files (it has no clap.preset-load extension)", self.info.kind))?;
            let location = CString::new(file.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
            if !from(self.raw.plugin, CLAP_PRESET_DISCOVERY_LOCATION_FILE, location.as_ptr(), ptr::null()) {
                return Err(format!("{} could not load {}", self.info.kind, file.display()));
            }
        }
        self.sent = self.read_values();
        Ok(())
    }

    /// Current value of every param, by name.
    pub fn param_values(&self) -> BTreeMap<String, f64> {
        let spec = self.info.spec;
        self.info.params.iter().zip(self.read_values()).zip(&spec.params).filter(|((_, v), _)| v.is_finite()).map(|((p, v), s)| (p.name.to_string(), v.clamp(s.min, s.max))).collect()
    }

    /// A param change addressed by CLAP id (from the sandbox parent); dropped when the plugin
    /// already has that value.
    fn push_param_by_id(&mut self, id: u32, v: f64) {
        if let Some(&i) = self.ids.get(&id) {
            if self.sent[i] == v {
                return;
            }
            self.sent[i] = v;
        }
        self.push_param_id(id, v);
    }

    fn push_note(&mut self, ty: clap_event_type, key: u8, velocity: f64) {
        let header = clap_event_header { size: std::mem::size_of::<clap_event_note>() as u32, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: ty, flags: 0 };
        self.events.push(Ev { note: clap_event_note { header, note_id: -1, port_index: 0, channel: 0, key: key as i16, velocity } });
    }

    fn push_param(&mut self, name: &str, v: f64) {
        let Some(&i) = self.index.get(name) else { return };
        if self.sent[i] == v {
            return;
        }
        self.sent[i] = v;
        self.push_param_id(self.info.params[i].id, v);
    }

    fn push_param_id(&mut self, id: u32, v: f64) {
        let header = clap_event_header { size: std::mem::size_of::<clap_event_param_value>() as u32, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_PARAM_VALUE, flags: 0 };
        self.events.push(Ev { param: clap_event_param_value { header, param_id: id, cookie: ptr::null_mut(), note_id: -1, port_index: -1, channel: -1, key: -1, value: v } });
    }

    /// Run the plugin for `n` frames (n <= MAX_FRAMES). Inputs must already be in `self.ins`.
    fn run(&mut self, n: usize) -> bool {
        if self.failed {
            self.events.clear();
            return false;
        }
        unsafe {
            let p = self.raw.plugin;
            IN_PROCESS.with(|c| c.set(true));
            if !self.raw.processing {
                let ok = match (*p).start_processing {
                    Some(f) => f(p),
                    None => true,
                };
                if !ok {
                    IN_PROCESS.with(|c| c.set(false));
                    self.failed = true;
                    eprintln!("clap: {} refused to start processing", self.info.kind);
                    return false;
                }
                self.raw.processing = true;
            }
            // CLAP wants events ordered by time; ours all sit at time 0, params first is fine.
            let in_events = clap_input_events { ctx: &self.events as *const Vec<Ev> as *mut c_void, size: Some(in_size), get: Some(in_get) };
            let out_events = clap_output_events { ctx: ptr::null_mut(), try_push: Some(out_push) };
            let mk = |ports: &mut Vec<Port>| -> Vec<clap_audio_buffer> { ports.iter_mut().map(|pt| clap_audio_buffer { data32: pt.ptrs.as_mut_ptr(), data64: ptr::null_mut(), channel_count: pt.ptrs.len() as u32, latency: 0, constant_mask: 0 }).collect() };
            let in_bufs = mk(&mut self.ins);
            let mut out_bufs = mk(&mut self.outs);
            let header = clap_event_header { size: std::mem::size_of::<clap_event_transport>() as u32, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_TRANSPORT, flags: 0 };
            let mut transport: clap_event_transport = std::mem::zeroed();
            transport.header = header;
            transport.flags = CLAP_TRANSPORT_HAS_TEMPO | CLAP_TRANSPORT_HAS_TIME_SIGNATURE | CLAP_TRANSPORT_IS_PLAYING;
            transport.tempo = self.tempo;
            transport.tsig_num = 4;
            transport.tsig_denom = 4;
            let process = clap_process {
                steady_time: self.steady,
                frames_count: n as u32,
                transport: &transport,
                audio_inputs: if in_bufs.is_empty() { ptr::null() } else { in_bufs.as_ptr() },
                audio_outputs: out_bufs.as_mut_ptr(),
                audio_inputs_count: in_bufs.len() as u32,
                audio_outputs_count: out_bufs.len() as u32,
                in_events: &in_events,
                out_events: &out_events,
            };
            let status = match (*p).process {
                Some(f) => f(p, &process),
                None => CLAP_PROCESS_ERROR,
            };
            IN_PROCESS.with(|c| c.set(false));
            self.events.clear();
            self.steady += n as i64;
            status != CLAP_PROCESS_ERROR
        }
    }

    fn out_frame(&self, i: usize) -> Frame {
        let o = &self.outs[0].bufs;
        let l = o[0][i] as f64;
        let r = if o.len() > 1 { o[1][i] as f64 } else { l };
        // A misbehaving plugin must not poison the mix bus with NaN or infinity.
        [if l.is_finite() { l } else { 0.0 }, if r.is_finite() { r } else { 0.0 }]
    }

    fn do_reset(&mut self) {
        self.events.clear();
        self.held = [false; 128];
        unsafe {
            if let Some(f) = (*self.raw.plugin).reset {
                f(self.raw.plugin);
            }
        }
    }
}

impl Instrument for ClapInstance {
    fn set_param(&mut self, name: &str, v: f64) {
        self.push_param(name, v);
    }

    fn note_on(&mut self, pitch: u8, vel: u8) {
        let k = pitch.min(127);
        self.held[k as usize] = true;
        self.push_note(CLAP_EVENT_NOTE_ON, k, vel as f64 / 127.0);
    }

    fn note_off(&mut self, pitch: u8) {
        let k = pitch.min(127);
        self.held[k as usize] = false;
        self.push_note(CLAP_EVENT_NOTE_OFF, k, 0.0);
    }

    fn all_off(&mut self) {
        for k in 0..128u8 {
            if self.held[k as usize] {
                self.held[k as usize] = false;
                self.push_note(CLAP_EVENT_NOTE_OFF, k, 0.0);
            }
        }
    }

    fn reset(&mut self) {
        self.do_reset();
    }

    fn process(&mut self, out: &mut [Frame]) {
        for chunk in out.chunks_mut(MAX_FRAMES) {
            let n = chunk.len();
            for port in self.ins.iter_mut() {
                for b in port.bufs.iter_mut() {
                    b[..n].fill(0.0);
                }
            }
            if self.run(n) {
                for (i, f) in chunk.iter_mut().enumerate() {
                    let y = self.out_frame(i);
                    f[0] += y[0];
                    f[1] += y[1];
                }
            }
        }
    }

    fn set_tempo(&mut self, bpm: f64) {
        self.tempo = bpm;
    }

    fn latency(&self) -> usize {
        self.latency
    }

    fn set_state(&mut self, state: &[u8]) {
        if let Err(e) = self.load_state(state) {
            eprintln!("clap: {e}");
        }
    }
}

impl Effect for ClapInstance {
    fn set_param(&mut self, name: &str, v: f64) {
        self.push_param(name, v);
    }

    fn set_state(&mut self, state: &[u8]) {
        if let Err(e) = self.load_state(state) {
            eprintln!("clap: {e}");
        }
    }

    fn process(&mut self, buf: &mut [Frame], ctx: &FxCtx) {
        self.tempo = ctx.tempo;
        let mut done = 0;
        for chunk in buf.chunks_mut(MAX_FRAMES) {
            let n = chunk.len();
            for (pi, port) in self.ins.iter_mut().enumerate() {
                // port 0 = main input, port 1 = sidechain key when one is routed
                let key = if pi == 1 { ctx.key.map(|k| &k[done..done + n]) } else { None };
                for (ci, b) in port.bufs.iter_mut().enumerate() {
                    match (pi, key) {
                        (0, _) => {
                            for (i, f) in chunk.iter().enumerate() {
                                b[i] = if port.ptrs.len() == 1 { ((f[0] + f[1]) * 0.5) as f32 } else { f[ci.min(1)] as f32 };
                            }
                        }
                        (1, Some(k)) => {
                            for (i, f) in k.iter().enumerate() {
                                b[i] = f[ci.min(1)] as f32;
                            }
                        }
                        _ => b[..n].fill(0.0),
                    }
                }
            }
            if self.run(n) {
                for (i, f) in chunk.iter_mut().enumerate() {
                    *f = self.out_frame(i);
                }
            }
            // On failure the audio passes through unchanged.
            done += n;
        }
    }

    fn latency(&self) -> usize {
        self.latency
    }

    fn reset(&mut self) {
        self.do_reset();
    }
}

pub fn create_instrument(kind: &str, sr: f64) -> Option<Box<dyn Instrument>> {
    let info = find(kind)?;
    if !info.spec.instrument {
        return None;
    }
    if let Some(exe) = HOST_EXE.get() {
        return Some(Box::new(SandboxInstance::new(exe, info, sr)));
    }
    match ClapInstance::new(kind, sr) {
        Ok(i) => Some(Box::new(i)),
        Err(e) => {
            eprintln!("clap: {e}");
            None
        }
    }
}

pub fn create_effect(kind: &str, sr: f64) -> Option<Box<dyn Effect>> {
    let info = find(kind)?;
    if info.spec.instrument {
        return None;
    }
    if let Some(exe) = HOST_EXE.get() {
        return Some(Box::new(SandboxInstance::new(exe, info, sr)));
    }
    match ClapInstance::new(kind, sr) {
        Ok(i) => Some(Box::new(i)),
        Err(e) => {
            eprintln!("clap: {e}");
            None
        }
    }
}

// ------------------------------------------------------------------- sandbox

use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const SCAN_MARK: &str = "DAW-PLUGIN-SCAN:";
const OP_PROCESS: u8 = 1;
const OP_RESET: u8 = 2;
const OP_STATE: u8 = 3;
const EV_NOTE_ON: u8 = 0;
const EV_NOTE_OFF: u8 = 1;
const EV_PARAM: u8 = 2;
const EV_ALL_OFF: u8 = 3;
const EV_TEMPO: u8 = 4;
/// A plugin that takes longer than this for one block is treated as hung.
const IO_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_RESTARTS: u32 = 5;

#[derive(Serialize, Deserialize)]
struct ScanParam {
    name: String,
    id: u32,
    min: f64,
    max: f64,
    default: f64,
    options: Vec<String>,
    desc: String,
}

#[derive(Serialize, Deserialize)]
struct ScanPlugin {
    kind: String,
    name: String,
    vendor: String,
    instrument: bool,
    desc: String,
    params: Vec<ScanParam>,
}

fn child_command(exe: &Path) -> Command {
    let mut c = Command::new(exe);
    // children must load plugins themselves, never spawn their own children
    c.env("DAW_CLAP_INPROCESS", "1").stdin(Stdio::null());
    c
}

/// Read a plugin file's descriptors in a child process, so a plugin that crashes while being
/// inspected only loses itself.
fn scan_in_child(exe: &Path, file: &Path) -> Result<Vec<PluginInfo>, String> {
    let out = child_command(exe).arg("plugin-scan").arg(file).stderr(Stdio::inherit()).output().map_err(|e| format!("cannot run {}: {e}", exe.display()))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let Some(line) = text.lines().rev().find_map(|l| l.strip_prefix(SCAN_MARK)) else {
        return Err(format!("the scan process failed ({})", out.status));
    };
    let list: Vec<ScanPlugin> = serde_json::from_str(line).map_err(|e| e.to_string())?;
    Ok(list
        .into_iter()
        .map(|sp| {
            let kind = leak(sp.kind);
            let mut params = Vec::new();
            let mut specs = Vec::new();
            for p in sp.params {
                let name = leak(p.name);
                params.push(ParamMap { name, id: p.id });
                specs.push(ParamSpec { name, min: p.min, max: p.max, default: p.default, unit: "", options: p.options.into_iter().map(leak).collect(), desc: leak(p.desc) });
            }
            let spec: &'static DeviceSpec = Box::leak(Box::new(DeviceSpec { kind, instrument: sp.instrument, desc: leak(sp.desc), params: specs, presets: vec![] }));
            PluginInfo { kind, name: sp.name, vendor: sp.vendor, path: file.to_path_buf(), spec, id: CString::new(kind.trim_start_matches("clap:")).unwrap_or_default(), factory: ptr::null(), params }
        })
        .collect())
}

/// `daw plugin-scan <file>`: print the plugins in one file as a JSON line.
pub fn child_scan(file: &Path) -> Result<(), String> {
    let list = unsafe { scan_file(file)? };
    let out: Vec<ScanPlugin> = list
        .iter()
        .map(|p| ScanPlugin {
            kind: p.kind.to_string(),
            name: p.name.clone(),
            vendor: p.vendor.clone(),
            instrument: p.spec.instrument,
            desc: p.spec.desc.to_string(),
            params: p.spec.params.iter().zip(&p.params).map(|(s, m)| ScanParam { name: s.name.to_string(), id: m.id, min: s.min, max: s.max, default: s.default, options: s.options.iter().map(|o| o.to_string()).collect(), desc: s.desc.to_string() }).collect(),
        })
        .collect();
    println!("\n{SCAN_MARK}{}", serde_json::to_string(&out).map_err(|e| e.to_string())?);
    Ok(())
}

fn read_u32(r: &mut impl Read) -> std::io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_f64(r: &mut impl Read) -> std::io::Result<f64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(f64::from_le_bytes(b))
}

fn read_frames(r: &mut impl Read, n: usize, scratch: &mut Vec<u8>) -> std::io::Result<Vec<Frame>> {
    scratch.resize(n * 8, 0);
    r.read_exact(scratch)?;
    Ok(scratch.chunks_exact(8).map(|c| [f32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f64, f32::from_le_bytes([c[4], c[5], c[6], c[7]]) as f64]).collect())
}

fn put_frames(out: &mut Vec<u8>, frames: &[Frame]) {
    for f in frames {
        out.extend_from_slice(&(f[0] as f32).to_le_bytes());
        out.extend_from_slice(&(f[1] as f32).to_le_bytes());
    }
}

/// `daw plugin-host <file> <kind> <sample rate> <socket>`: host one plugin instance and serve
/// process requests until the parent goes away.
pub fn child_host(file: &Path, kind: &str, sr: f64, socket: &Path) -> Result<(), String> {
    let mut stream = UnixStream::connect(socket).map_err(|e| format!("cannot reach the server: {e}"))?;
    let created = unsafe { scan_file(file) }.and_then(|list| {
        let list: &'static Vec<PluginInfo> = Box::leak(Box::new(list));
        let info = list.iter().find(|p| p.kind == kind).ok_or_else(|| format!("{kind} is not in {}", file.display()))?;
        ClapInstance::from_info(info, sr)
    });
    let mut inst = match created {
        Ok(i) => i,
        Err(e) => {
            let mut msg = b"ER".to_vec();
            msg.extend_from_slice(&(e.len() as u32).to_le_bytes());
            msg.extend_from_slice(e.as_bytes());
            let _ = stream.write_all(&msg);
            return Err(e);
        }
    };
    let instrument = inst.info.spec.instrument;
    let mut hello = b"OK".to_vec();
    hello.extend_from_slice(&(inst.latency as u32).to_le_bytes());
    stream.write_all(&hello).map_err(|e| e.to_string())?;
    let mut scratch = Vec::new();
    let mut reply = Vec::new();
    let mut tempo = 120.0;
    loop {
        let mut op = [0u8; 1];
        if stream.read_exact(&mut op).is_err() {
            return Ok(()); // parent closed the socket
        }
        let io = |e: std::io::Error| e.to_string();
        match op[0] {
            OP_RESET => {
                inst.do_reset();
                stream.write_all(&[1]).map_err(io)?;
            }
            OP_STATE => {
                let n = read_u32(&mut stream).map_err(io)? as usize;
                if n > MAX_STATE {
                    return Err("state too large".into());
                }
                let mut bytes = vec![0u8; n];
                stream.read_exact(&mut bytes).map_err(io)?;
                let ok = match inst.load_state(&bytes) {
                    Ok(()) => 1,
                    Err(e) => {
                        eprintln!("clap: {e}");
                        0
                    }
                };
                stream.write_all(&[ok]).map_err(io)?;
            }
            OP_PROCESS => {
                let n = read_u32(&mut stream).map_err(io)? as usize;
                let n_events = read_u32(&mut stream).map_err(io)?;
                let flags = read_u32(&mut stream).map_err(io)?;
                for _ in 0..n_events {
                    let mut ty = [0u8; 1];
                    stream.read_exact(&mut ty).map_err(io)?;
                    let a = read_u32(&mut stream).map_err(io)?;
                    let v = read_f64(&mut stream).map_err(io)?;
                    match ty[0] {
                        EV_NOTE_ON => Instrument::note_on(&mut inst, a as u8, v as u8),
                        EV_NOTE_OFF => Instrument::note_off(&mut inst, a as u8),
                        EV_PARAM => inst.push_param_by_id(a, v),
                        EV_ALL_OFF => Instrument::all_off(&mut inst),
                        EV_TEMPO => tempo = v,
                        _ => {}
                    }
                }
                if n > MAX_FRAMES {
                    return Err("block too large".into());
                }
                let mut buf = if instrument { vec![[0.0; 2]; n] } else { read_frames(&mut stream, n, &mut scratch).map_err(io)? };
                let key = if flags & 1 != 0 { Some(read_frames(&mut stream, n, &mut scratch).map_err(io)?) } else { None };
                if instrument {
                    inst.tempo = tempo;
                    Instrument::process(&mut inst, &mut buf);
                } else {
                    Effect::process(&mut inst, &mut buf, &FxCtx { sr, tempo, key: key.as_deref() });
                }
                reply.clear();
                reply.push(1);
                put_frames(&mut reply, &buf);
                stream.write_all(&reply).map_err(io)?;
            }
            _ => return Err("unknown request".into()),
        }
    }
}

struct Link {
    child: Child,
    stream: UnixStream,
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A plugin instance living in a child process.
pub struct SandboxInstance {
    exe: PathBuf,
    info: &'static PluginInfo,
    sr: f64,
    link: Option<Link>,
    /// Current value of each param (NaN = never set), replayed when the plugin is restarted.
    values: Vec<f64>,
    /// Saved state to restore, replayed (before the params) when the plugin is restarted.
    state: Option<Vec<u8>>,
    index: HashMap<&'static str, usize>,
    events: Vec<(u8, u32, f64)>,
    latency: usize,
    tempo: f64,
    restarts: u32,
    msg: Vec<u8>,
    resp: Vec<u8>,
}

fn spawn_link(exe: &Path, info: &PluginInfo, sr: f64) -> Result<(Link, usize), String> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let sock = std::env::temp_dir().join(format!("daw-plugin-{}-{n}.sock", std::process::id()));
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock).map_err(|e| format!("cannot create {}: {e}", sock.display()))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let spawned = child_command(exe).arg("plugin-host").arg(&info.path).arg(info.kind).arg(sr.to_string()).arg(&sock).stdout(Stdio::null()).stderr(Stdio::inherit()).spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&sock);
            return Err(format!("cannot start the plugin host {}: {e}", exe.display()));
        }
    };
    let started = Instant::now();
    let accepted = loop {
        match listener.accept() {
            Ok((s, _)) => break Ok(s),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if let Ok(Some(status)) = child.try_wait() {
                    break Err(format!("the plugin host exited while loading ({status})"));
                }
                if started.elapsed() > Duration::from_secs(20) {
                    break Err("the plugin host did not start within 20 s".to_string());
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(e) => break Err(e.to_string()),
        }
    };
    let _ = std::fs::remove_file(&sock);
    let stream = match accepted {
        Ok(s) => s,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    };
    let mut link = Link { child, stream };
    let io = |e: std::io::Error| format!("the plugin host stopped while loading: {e}");
    link.stream.set_nonblocking(false).map_err(io)?;
    link.stream.set_read_timeout(Some(Duration::from_secs(30))).map_err(io)?;
    let mut tag = [0u8; 2];
    link.stream.read_exact(&mut tag).map_err(io)?;
    let n = read_u32(&mut link.stream).map_err(io)? as usize;
    if &tag != b"OK" {
        let mut text = vec![0u8; n.min(4096)];
        link.stream.read_exact(&mut text).map_err(io)?;
        return Err(String::from_utf8_lossy(&text).into_owned());
    }
    link.stream.set_read_timeout(Some(IO_TIMEOUT)).map_err(io)?;
    link.stream.set_write_timeout(Some(IO_TIMEOUT)).map_err(io)?;
    Ok((link, n))
}

impl SandboxInstance {
    fn new(exe: &Path, info: &'static PluginInfo, sr: f64) -> SandboxInstance {
        let index = info.params.iter().enumerate().map(|(i, p)| (p.name, i)).collect();
        let mut s = SandboxInstance { exe: exe.to_path_buf(), info, sr, link: None, values: vec![f64::NAN; info.params.len()], state: None, index, events: Vec::with_capacity(256), latency: 0, tempo: 120.0, restarts: 0, msg: Vec::new(), resp: Vec::new() };
        s.start();
        s
    }

    fn start(&mut self) {
        match spawn_link(&self.exe, self.info, self.sr) {
            Ok((link, latency)) => {
                self.link = Some(link);
                self.latency = latency;
                // bring a fresh process up to the current state: saved state first, then params
                self.send_state();
                self.events.retain(|e| e.0 != EV_PARAM);
                for (i, v) in self.values.iter().enumerate() {
                    if !v.is_nan() {
                        self.events.push((EV_PARAM, self.info.params[i].id, *v));
                    }
                }
            }
            Err(e) => eprintln!("clap: {}: {e}", self.info.kind),
        }
    }

    fn send_state(&mut self) {
        let (Some(link), Some(state)) = (self.link.as_mut(), self.state.as_ref()) else { return };
        let mut head = vec![OP_STATE];
        head.extend_from_slice(&(state.len() as u32).to_le_bytes());
        let mut r = [0u8; 1];
        let ok = link.stream.write_all(&head).is_ok() && link.stream.write_all(state).is_ok() && link.stream.read_exact(&mut r).is_ok();
        if !ok {
            self.fail("crashed while restoring its state");
        }
    }

    fn store_state(&mut self, state: &[u8]) {
        self.state = Some(state.to_vec());
        self.send_state();
    }

    fn fail(&mut self, why: &str) {
        eprintln!("clap: {} {why}; it is bypassed until the transport is reset", self.info.kind);
        self.link = None; // kills the child
        self.events.clear();
    }

    fn set(&mut self, name: &str, v: f64) {
        let Some(&i) = self.index.get(name) else { return };
        if self.values[i] == v {
            return;
        }
        self.values[i] = v;
        self.events.push((EV_PARAM, self.info.params[i].id, v));
    }

    /// One request/response round trip. `input` is None for instruments. Returns false on failure.
    fn exchange(&mut self, n: usize, input: Option<&[Frame]>, key: Option<&[Frame]>) -> bool {
        let Some(link) = self.link.as_mut() else {
            self.events.clear();
            return false;
        };
        let msg = &mut self.msg;
        msg.clear();
        msg.push(OP_PROCESS);
        msg.extend_from_slice(&(n as u32).to_le_bytes());
        msg.extend_from_slice(&(self.events.len() as u32 + 1).to_le_bytes());
        msg.extend_from_slice(&(key.is_some() as u32).to_le_bytes());
        msg.push(EV_TEMPO);
        msg.extend_from_slice(&0u32.to_le_bytes());
        msg.extend_from_slice(&self.tempo.to_le_bytes());
        for (ty, a, v) in self.events.drain(..) {
            msg.push(ty);
            msg.extend_from_slice(&a.to_le_bytes());
            msg.extend_from_slice(&v.to_le_bytes());
        }
        if let Some(x) = input {
            put_frames(msg, x);
        }
        if let Some(k) = key {
            put_frames(msg, k);
        }
        self.resp.resize(1 + n * 8, 0);
        let ok = link.stream.write_all(msg).is_ok() && link.stream.read_exact(&mut self.resp).is_ok() && self.resp[0] == 1;
        if !ok {
            // give a dying process a moment to finish dying before calling it a hang
            let mut hung = true;
            for _ in 0..25 {
                if !matches!(link.child.try_wait(), Ok(None)) {
                    hung = false;
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            self.fail(if hung { "stopped responding" } else { "crashed" });
        }
        ok
    }

    fn out_frame(&self, i: usize) -> Frame {
        let c = &self.resp[1 + i * 8..9 + i * 8];
        [f32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f64, f32::from_le_bytes([c[4], c[5], c[6], c[7]]) as f64]
    }

    fn do_reset(&mut self) {
        if self.link.is_none() {
            if self.restarts < MAX_RESTARTS {
                self.restarts += 1;
                self.start();
            }
            return;
        }
        self.events.retain(|e| e.0 == EV_PARAM);
        let ok = {
            let link = self.link.as_mut().unwrap();
            let mut r = [0u8; 1];
            link.stream.write_all(&[OP_RESET]).is_ok() && link.stream.read_exact(&mut r).is_ok()
        };
        if !ok {
            self.fail("crashed");
        }
    }
}

impl Instrument for SandboxInstance {
    fn set_param(&mut self, name: &str, v: f64) {
        self.set(name, v);
    }
    fn note_on(&mut self, pitch: u8, vel: u8) {
        self.events.push((EV_NOTE_ON, pitch as u32, vel as f64));
    }
    fn note_off(&mut self, pitch: u8) {
        self.events.push((EV_NOTE_OFF, pitch as u32, 0.0));
    }
    fn all_off(&mut self) {
        self.events.push((EV_ALL_OFF, 0, 0.0));
    }
    fn reset(&mut self) {
        self.do_reset();
    }
    fn process(&mut self, out: &mut [Frame]) {
        for chunk in out.chunks_mut(MAX_FRAMES) {
            if self.exchange(chunk.len(), None, None) {
                for (i, f) in chunk.iter_mut().enumerate() {
                    let y = self.out_frame(i);
                    f[0] += y[0];
                    f[1] += y[1];
                }
            }
        }
    }
    fn set_tempo(&mut self, bpm: f64) {
        self.tempo = bpm;
    }
    fn latency(&self) -> usize {
        self.latency
    }
    fn set_state(&mut self, state: &[u8]) {
        self.store_state(state);
    }
}

impl Effect for SandboxInstance {
    fn set_param(&mut self, name: &str, v: f64) {
        self.set(name, v);
    }
    fn set_state(&mut self, state: &[u8]) {
        self.store_state(state);
    }
    fn process(&mut self, buf: &mut [Frame], ctx: &FxCtx) {
        self.tempo = ctx.tempo;
        let mut done = 0;
        for chunk in buf.chunks_mut(MAX_FRAMES) {
            let n = chunk.len();
            let key = ctx.key.map(|k| &k[done..done + n]);
            if self.exchange(n, Some(chunk), key) {
                for (i, f) in chunk.iter_mut().enumerate() {
                    *f = self.out_frame(i);
                }
            }
            done += n;
        }
    }
    fn latency(&self) -> usize {
        self.latency
    }
    fn reset(&mut self) {
        self.do_reset();
    }
}

// ------------------------------------------------------------------- patches

/// One of a plugin's own presets, as found on disk.
pub struct Preset {
    /// Path below its library folder, without the file extension: "Basses/Attack Bass".
    pub name: String,
    pub path: PathBuf,
}

/// What a patch leaves behind once the plugin has loaded it.
pub struct Patch {
    pub state: Vec<u8>,
    pub params: BTreeMap<String, f64>,
}

/// Where a plugin file says its presets live.
#[derive(Serialize, Deserialize, Default)]
struct Discovered {
    /// File extensions without the dot, lower case; empty means every file.
    extensions: Vec<String>,
    locations: Vec<String>,
}

const PRESETS_MARK: &str = "DAW-PLUGIN-PRESETS:";
const MAX_PRESETS: usize = 100_000;

unsafe extern "C" fn idx_filetype(i: *const clap_preset_discovery_indexer, ft: *const clap_preset_discovery_filetype) -> bool {
    let found = &mut *((*i).indexer_data as *mut Discovered);
    if !ft.is_null() {
        found.extensions.push(cstr((*ft).file_extension).trim_start_matches('.').to_ascii_lowercase());
    }
    true
}
unsafe extern "C" fn idx_location(i: *const clap_preset_discovery_indexer, loc: *const clap_preset_discovery_location) -> bool {
    let found = &mut *((*i).indexer_data as *mut Discovered);
    if !loc.is_null() && (*loc).kind == CLAP_PRESET_DISCOVERY_LOCATION_FILE && !(*loc).location.is_null() {
        found.locations.push(cstr((*loc).location));
    }
    true
}
unsafe extern "C" fn idx_soundpack(_i: *const clap_preset_discovery_indexer, _s: *const clap_preset_discovery_soundpack) -> bool {
    true
}
unsafe extern "C" fn idx_extension(_i: *const clap_preset_discovery_indexer, _id: *const c_char) -> *const c_void {
    ptr::null()
}

/// Ask a plugin file's preset discovery providers where its presets live. A file without the
/// factory simply has none.
unsafe fn discover(path: &Path) -> Result<Discovered, String> {
    let entry = open_entry(path)?;
    let get = entry.get_factory.ok_or("no get_factory")?;
    let mut factory = get(CLAP_PRESET_DISCOVERY_FACTORY_ID.as_ptr()) as *const clap_preset_discovery_factory;
    if factory.is_null() {
        factory = get(CLAP_PRESET_DISCOVERY_FACTORY_ID_COMPAT.as_ptr()) as *const clap_preset_discovery_factory;
    }
    if factory.is_null() {
        return Ok(Discovered::default());
    }
    let (Some(count), Some(get_desc), Some(create)) = ((*factory).count, (*factory).get_descriptor, (*factory).create) else { return Ok(Discovered::default()) };
    let found = Box::into_raw(Box::new(Discovered::default()));
    let indexer = clap_preset_discovery_indexer {
        clap_version: CLAP_VERSION,
        name: c"Web DAW".as_ptr(),
        vendor: c"Web DAW".as_ptr(),
        url: c"".as_ptr(),
        version: c"0.1.0".as_ptr(),
        indexer_data: found as *mut c_void,
        declare_filetype: Some(idx_filetype),
        declare_location: Some(idx_location),
        declare_soundpack: Some(idx_soundpack),
        get_extension: Some(idx_extension),
    };
    for i in 0..count(factory) {
        let desc = get_desc(factory, i);
        if desc.is_null() || (*desc).id.is_null() {
            continue;
        }
        let provider = create(factory, &indexer, (*desc).id);
        if provider.is_null() {
            continue;
        }
        if let Some(init) = (*provider).init {
            init(provider);
        }
        if let Some(destroy) = (*provider).destroy {
            destroy(provider);
        }
    }
    Ok(*Box::from_raw(found))
}

/// `daw plugin-presets <file>`: print where the file's presets live as a JSON line.
pub fn child_presets(file: &Path) -> Result<(), String> {
    let found = unsafe { discover(file)? };
    println!("\n{PRESETS_MARK}{}", serde_json::to_string(&found).map_err(|e| e.to_string())?);
    Ok(())
}

fn discover_for(info: &PluginInfo) -> Result<Discovered, String> {
    let Some(exe) = HOST_EXE.get() else { return unsafe { discover(&info.path) } };
    let out = child_command(exe).arg("plugin-presets").arg(&info.path).stderr(Stdio::inherit()).output().map_err(|e| format!("cannot run {}: {e}", exe.display()))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().rev().find_map(|l| l.strip_prefix(PRESETS_MARK)).ok_or_else(|| format!("the preset scan failed ({})", out.status))?;
    serde_json::from_str(line).map_err(|e| e.to_string())
}

fn crawl(root: &Path, dir: &Path, depth: usize, exts: &[String], out: &mut Vec<Preset>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if out.len() >= MAX_PRESETS {
            return;
        }
        if p.is_dir() {
            if depth < 8 {
                crawl(root, &p, depth + 1, exts, out);
            }
            continue;
        }
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if exts.is_empty() || exts.iter().any(|e| e.is_empty() || *e == ext) {
            let rel = p.strip_prefix(root).unwrap_or(&p).with_extension("");
            out.push(Preset { name: rel.to_string_lossy().into_owned(), path: p });
        }
    }
}

/// The patches of a plugin: every preset file in the folders its discovery provider declares
/// (factory library first). Scanned once per plugin file; empty for plugins that declare none.
pub fn presets(kind: &str) -> std::sync::Arc<Vec<Preset>> {
    use std::sync::{Arc, Mutex};
    static CACHE: Mutex<Vec<(PathBuf, Arc<Vec<Preset>>)>> = Mutex::new(Vec::new());
    let Some(info) = find(kind) else { return Arc::new(vec![]) };
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, list)) = cache.iter().find(|(p, _)| *p == info.path) {
        return list.clone();
    }
    let found = discover_for(info).unwrap_or_else(|e| {
        eprintln!("clap: {kind}: {e}");
        Discovered::default()
    });
    let mut list = Vec::new();
    for loc in &found.locations {
        let root = Path::new(loc);
        if root.is_dir() {
            crawl(root, root, 0, &found.extensions, &mut list);
        } else if root.is_file() {
            list.push(Preset { name: root.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), path: root.to_path_buf() });
        }
    }
    // the same name in a later folder (a user copy of a factory patch) is hidden by the first
    let mut seen = std::collections::HashSet::new();
    list.retain(|p| seen.insert(p.name.to_ascii_lowercase()));
    let list = Arc::new(list);
    cache.push((info.path.clone(), list.clone()));
    list
}

/// Patches whose name contains every word of `query` (case-insensitive).
pub fn search_presets(kind: &str, query: &str) -> Vec<String> {
    let words: Vec<String> = query.split_whitespace().map(|w| w.to_ascii_lowercase()).collect();
    presets(kind).iter().filter(|p| { let n = p.name.to_ascii_lowercase(); words.iter().all(|w| n.contains(w)) }).map(|p| p.name.clone()).collect()
}

/// Resolve what a user wrote for "patch" to a display name and a file: a patch name
/// ("Basses/Attack Bass"), just its last part when that is unambiguous ("Attack Bass"), or a
/// path to a preset file (absolute, or relative to the project folder).
pub fn find_preset(kind: &str, name: &str, project_dir: &Path) -> Result<(String, PathBuf), String> {
    let list = presets(kind);
    let want = name.trim().to_ascii_lowercase();
    if let Some(p) = list.iter().find(|p| p.name.to_ascii_lowercase() == want) {
        return Ok((p.name.clone(), p.path.clone()));
    }
    let tails: Vec<&Preset> = list.iter().filter(|p| p.name.rsplit('/').next().map(|t| t.to_ascii_lowercase() == want).unwrap_or(false)).collect();
    match tails.len() {
        1 => return Ok((tails[0].name.clone(), tails[0].path.clone())),
        0 => {}
        _ => return Err(format!("{} patches are called \"{name}\": {}. Give the full name.", tails.len(), tails.iter().take(12).map(|p| p.name.as_str()).collect::<Vec<_>>().join(", "))),
    }
    let as_path = if Path::new(name).is_absolute() { PathBuf::from(name) } else { project_dir.join(name) };
    if as_path.is_file() {
        let label = as_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| name.to_string());
        return Ok((label, as_path));
    }
    if list.is_empty() {
        return Err(format!("{kind} has no patch library on this machine and \"{name}\" is not a preset file. Pass a path to one of the plugin's preset files."));
    }
    let near = search_presets(kind, name);
    let hint = if near.is_empty() { String::new() } else { format!(" Close matches: {}.", near.iter().take(12).map(|s| s.as_str()).collect::<Vec<_>>().join(", ")) };
    Err(format!("{kind} has no patch \"{name}\".{hint} describe \"patches:{kind} <words>\" searches its {} patches.", list.len()))
}

fn patch_from(inst: &mut ClapInstance, file: &Path) -> Result<Patch, String> {
    inst.load_preset_file(file)?;
    let state = inst.save_state()?;
    Ok(Patch { state, params: inst.param_values() })
}

#[derive(Serialize, Deserialize)]
struct PatchReply {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    params: BTreeMap<String, f64>,
}

/// `daw plugin-preset <file> <kind> <preset file> <out>`: load a preset in this process, write
/// the plugin's state to `<out>` and the outcome (param values or an error) to `<out>.json`.
pub fn child_preset(file: &Path, kind: &str, preset: &Path, out: &Path) -> Result<(), String> {
    let result = unsafe { scan_file(file) }.and_then(|list| {
        let list: &'static Vec<PluginInfo> = Box::leak(Box::new(list));
        let info = list.iter().find(|p| p.kind == kind).ok_or_else(|| format!("{kind} is not in {}", file.display()))?;
        let mut inst = ClapInstance::from_info(info, 48000.0)?;
        patch_from(&mut inst, preset)
    });
    let reply = match result {
        Ok(patch) => {
            std::fs::write(out, &patch.state).map_err(|e| e.to_string())?;
            PatchReply { error: None, params: patch.params }
        }
        Err(e) => PatchReply { error: Some(e), params: BTreeMap::new() },
    };
    let mut json = out.as_os_str().to_owned();
    json.push(".json");
    std::fs::write(PathBuf::from(json), serde_json::to_vec(&reply).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

/// Have a plugin load one of its preset files and report the state and param values that
/// result. Runs in a child process when the sandbox is on.
pub fn load_preset(kind: &str, file: &Path) -> Result<Patch, String> {
    let info = find(kind).ok_or_else(|| format!("CLAP plugin {kind} is not installed"))?;
    let Some(exe) = HOST_EXE.get() else {
        let mut inst = ClapInstance::new(kind, 48000.0)?;
        return patch_from(&mut inst, file);
    };
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let out = std::env::temp_dir().join(format!("daw-patch-{}-{n}.bin", std::process::id()));
    let mut json = out.as_os_str().to_owned();
    json.push(".json");
    let json = PathBuf::from(json);
    let _ = std::fs::remove_file(&out);
    let _ = std::fs::remove_file(&json);
    let mut child = child_command(exe).arg("plugin-preset").arg(&info.path).arg(kind).arg(file).arg(&out).stdout(Stdio::null()).stderr(Stdio::inherit()).spawn().map_err(|e| format!("cannot start the plugin host {}: {e}", exe.display()))?;
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) if started.elapsed() > Duration::from_secs(60) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("{kind} did not finish loading {} within 60 s", file.display()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(3)),
            Err(e) => break Err(e.to_string()),
        }
    };
    let reply = std::fs::read(&json).ok().and_then(|b| serde_json::from_slice::<PatchReply>(&b).ok());
    let state = std::fs::read(&out);
    let _ = std::fs::remove_file(&out);
    let _ = std::fs::remove_file(&json);
    let status = status?;
    match reply {
        Some(PatchReply { error: Some(e), .. }) => Err(e),
        Some(PatchReply { error: None, params }) => Ok(Patch { state: state.map_err(|e| format!("the plugin host left no state: {e}"))?, params }),
        None => Err(format!("{kind} crashed while loading {} ({status})", file.display())),
    }
}

fn content_hash(bytes: &[u8]) -> String {
    // two FNV-1a passes with different offsets: a file name, not a security boundary
    let mut a: u64 = 0xcbf29ce484222325;
    let mut b: u64 = 0x84222325cbf29ce4;
    for &x in bytes {
        a = (a ^ x as u64).wrapping_mul(0x100000001b3);
        b = (b ^ x as u64).wrapping_mul(0x100000001b3).rotate_left(5);
    }
    format!("{a:016x}{b:016x}")
}

type Baseline = std::sync::Arc<BTreeMap<String, f64>>;

fn baselines() -> &'static std::sync::Mutex<HashMap<String, Baseline>> {
    static B: OnceLock<std::sync::Mutex<HashMap<String, Baseline>>> = OnceLock::new();
    B.get_or_init(Default::default)
}

/// The param values a saved state produces, so summaries can show what was changed since the
/// patch was loaded. Known for states loaded in this process or recalled with `recall_patch`.
pub fn patch_baseline(state: &str) -> Option<Baseline> {
    baselines().lock().unwrap_or_else(|e| e.into_inner()).get(state).cloned()
}

/// Read the param values stored beside a state file (`<state>.json` without the `.bin`).
pub fn recall_patch(project_dir: &Path, state: &str) {
    if patch_baseline(state).is_some() {
        return;
    }
    let file = project_dir.join(state).with_extension("json");
    if let Some(params) = std::fs::read(file).ok().and_then(|b| serde_json::from_slice::<BTreeMap<String, f64>>(&b).ok()) {
        baselines().lock().unwrap_or_else(|e| e.into_inner()).insert(state.to_string(), std::sync::Arc::new(params));
    }
}

/// Load the patch `name` for a device of `kind` and save what it produces into the project
/// folder. Returns `{"state": <project-relative file>, "name": <patch name>, "params": {...}}`,
/// which the device commands accept as "__patch".
pub fn prepare_patch(project_dir: &Path, kind: &str, name: &str) -> Result<serde_json::Value, String> {
    if !kind.starts_with("clap:") {
        return Err(format!("\"patch\" loads a CLAP plugin's own preset; {kind} is a built-in device, use \"preset\""));
    }
    let (label, file) = find_preset(kind, name, project_dir)?;
    let patch = load_preset(kind, &file)?;
    let rel = format!("{STATE_DIR}/{}.bin", content_hash(&patch.state));
    let full = project_dir.join(&rel);
    let io = |e: std::io::Error| format!("cannot save the patch state in {}: {e}", project_dir.display());
    std::fs::create_dir_all(project_dir.join(STATE_DIR)).map_err(io)?;
    if !full.exists() {
        std::fs::write(&full, &patch.state).map_err(io)?;
    }
    std::fs::write(full.with_extension("json"), serde_json::to_vec(&patch.params).map_err(|e| e.to_string())?).map_err(io)?;
    baselines().lock().unwrap_or_else(|e| e.into_inner()).insert(rel.clone(), std::sync::Arc::new(patch.params.clone()));
    Ok(serde_json::json!({ "state": rel, "name": label, "params": patch.params }))
}
