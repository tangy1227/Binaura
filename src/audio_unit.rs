//! The Audio Unit, for Logic, GarageBand and other hosts on a Mac: the CLAP version behind a converter
//! (`clap-wrapper`). `cargo xtask bundle` packs it.
//!
//! The converter gets three things wrong, and this file puts them right:
//! - It never says how long an effect goes on sounding after its input has stopped. Apple asks this of everything with
//!   reverberation (`kAudioUnitProperty_TailTime`), and a host that takes no answer for "not at all" would cut the
//!   room off. See [`get_property`].
//! - It calls any thread the main one on which a host loads a session. nice-plug believes that, touches the open
//!   window from there, and the whole host aborts. See [`correct_main_thread`].
//! - It tells the host the values of a session while it still holds its lock on the Audio Unit. If the host is
//!   reading a value on another thread at that moment, each waits for the other for ever. See [`loading`].

use std::cell::Cell;
use std::ffi::{c_char, c_void, CStr};
use std::mem::{size_of, transmute};
use std::ptr::null;
use std::sync::OnceLock;

use clap_sys::ext::params::{clap_host_params, CLAP_EXT_PARAMS, CLAP_PARAM_RESCAN_VALUES};
use clap_sys::ext::thread_check::{clap_host_thread_check, CLAP_EXT_THREAD_CHECK};
use clap_wrapper::auv2::GetPluginFactoryAUV2;
use nice_plug::wrapper::clap::clap_host;

/// Seconds, longer than any room rings. Hosts use it as a limit, so it does not have to follow the settings.
const TAIL: f64 = 6.0;

// From Apple's AUComponent.h and AudioUnitProperties.h.
const GET_PROPERTY_INFO: i16 = 3;
const GET_PROPERTY: i16 = 4;
const SET_PROPERTY: i16 = 5;
const TAIL_TIME: u32 = 20;
const GLOBAL_SCOPE: u32 = 0;
const INVALID_SCOPE: i32 = -10866;
const INVALID_PARAMETER: i32 = -50;
const UNIMPLEMENTED: i32 = -4;

/// Stands for a function of any type; the selector says which it is.
type Method = unsafe extern "C" fn();
type Lookup = unsafe extern "C" fn(selector: i16) -> Option<Method>;
type GetPropertyInfo = unsafe extern "C" fn(*mut c_void, u32, u32, u32, *mut u32, *mut u8) -> i32;
type GetProperty = unsafe extern "C" fn(*mut c_void, u32, u32, u32, *mut c_void, *mut u32) -> i32;
type SetProperty = unsafe extern "C" fn(*mut c_void, u32, u32, u32, *const c_void, u32) -> i32;

/// `AudioComponentPlugInInterface` from Apple's AudioComponent.h.
#[repr(C)]
struct Interface {
    open: *const c_void,
    close: *const c_void,
    lookup: Option<Lookup>,
    reserved: *const c_void,
}

/// The converter's own `lookup`, the same function for every instance.
static LOOKUP: OnceLock<Lookup> = OnceLock::new();

/// Makes an instance. The bundle's Info.plist (`xtask/src/audio_unit.rs`) names this function.
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SpatializerAudioUnitFactory(description: *const c_void) -> *mut c_void {
    let interface: *mut Interface = GetPluginFactoryAUV2(description).cast();
    if let Some(interface) = interface.as_mut() {
        if let Some(original) = interface.lookup {
            let _ = LOOKUP.set(original);
            interface.lookup = Some(lookup);
        }
    }
    interface.cast()
}

unsafe extern "C" fn lookup(selector: i16) -> Option<Method> {
    match selector {
        GET_PROPERTY_INFO => Some(transmute::<GetPropertyInfo, Method>(get_property_info)),
        GET_PROPERTY => Some(transmute::<GetProperty, Method>(get_property)),
        SET_PROPERTY => Some(transmute::<SetProperty, Method>(set_property)),
        _ => original(selector),
    }
}

unsafe fn original(selector: i16) -> Option<Method> {
    LOOKUP.get().and_then(|lookup| lookup(selector))
}

unsafe extern "C" fn get_property_info(
    unit: *mut c_void,
    property: u32,
    scope: u32,
    element: u32,
    size: *mut u32,
    writable: *mut u8,
) -> i32 {
    if property != TAIL_TIME {
        return match original(GET_PROPERTY_INFO) {
            Some(method) => transmute::<Method, GetPropertyInfo>(method)(unit, property, scope, element, size, writable),
            None => UNIMPLEMENTED,
        };
    }
    if scope != GLOBAL_SCOPE {
        return INVALID_SCOPE;
    }
    if let Some(size) = size.as_mut() {
        *size = size_of::<f64>() as u32;
    }
    if let Some(writable) = writable.as_mut() {
        *writable = 0;
    }
    0
}

unsafe extern "C" fn get_property(
    unit: *mut c_void,
    property: u32,
    scope: u32,
    element: u32,
    data: *mut c_void,
    size: *mut u32,
) -> i32 {
    if property != TAIL_TIME {
        return match original(GET_PROPERTY) {
            Some(method) => transmute::<Method, GetProperty>(method)(unit, property, scope, element, data, size),
            None => UNIMPLEMENTED,
        };
    }
    if scope != GLOBAL_SCOPE {
        return INVALID_SCOPE;
    }
    let Some(size) = size.as_mut() else { return INVALID_PARAMETER };
    // Without `data` the host only wants to know the size.
    if !data.is_null() {
        if (*size as usize) < size_of::<f64>() {
            return INVALID_PARAMETER;
        }
        data.cast::<f64>().write_unaligned(TAIL);
    }
    *size = size_of::<f64>() as u32;
    0
}

/// Among many other things, this is how a host loads a session.
unsafe extern "C" fn set_property(
    unit: *mut c_void,
    property: u32,
    scope: u32,
    element: u32,
    data: *const c_void,
    size: u32,
) -> i32 {
    match original(SET_PROPERTY) {
        Some(method) => {
            loading(|| transmute::<Method, SetProperty>(method)(unit, property, scope, element, data, size))
        }
        None => UNIMPLEMENTED,
    }
}

/// The address the converter gives for itself as a host.
const CONVERTER: &CStr = c"https://github.com/free-audio/clap-wrapper";

type GetExtension = unsafe extern "C" fn(*const clap_host, *const c_char) -> *const c_void;
type RequestCallback = unsafe extern "C" fn(*const clap_host);

// The converter's own functions, the same for every instance.
static GET_EXTENSION: OnceLock<GetExtension> = OnceLock::new();
static REQUEST_CALLBACK: OnceLock<RequestCallback> = OnceLock::new();
static HOST_PARAMS: OnceLock<clap_host_params> = OnceLock::new();

static THREAD_CHECK: clap_host_thread_check =
    clap_host_thread_check { is_main_thread: Some(is_main_thread), is_audio_thread: Some(is_audio_thread) };

/// What a host may have the plugin do on any thread.
#[derive(Clone, Copy, PartialEq)]
pub enum Task {
    Nothing,
    Starting,
    Loading,
}

thread_local! {
    static TASK: Cell<Task> = const { Cell::new(Task::Nothing) };
    /// Whom to tell the values of the session this thread has just loaded.
    static LOADED: Cell<*const clap_host> = const { Cell::new(null()) };
}

unsafe extern "C" {
    /// From macOS: not 0 on the thread that windows belong to.
    fn pthread_main_np() -> i32;
}

/// Lets the functions below know what this thread is doing.
pub fn on_this_thread<T>(task: Task, work: impl FnOnce() -> T) -> T {
    let before = TASK.replace(task);
    let result = work();
    TASK.set(before);
    result
}

/// For a new instance, before it asks the host anything. Hosts other than the converter know their threads.
pub unsafe fn correct_main_thread(host: *const clap_host) {
    if host.is_null() || (*host).url.is_null() || CStr::from_ptr((*host).url) != CONVERTER {
        return;
    }
    let (Some(get), Some(request)) = ((*host).get_extension, (*host).request_callback) else { return };
    let _ = GET_EXTENSION.set(get);
    let _ = REQUEST_CALLBACK.set(request);
    // Ordinary members of the converter's object; only this view of it is constant.
    let host = host.cast_mut();
    (*host).get_extension = Some(get_extension);
    (*host).request_callback = Some(request_callback);
}

unsafe extern "C" fn get_extension(host: *const clap_host, id: *const c_char) -> *const c_void {
    let Some(original) = GET_EXTENSION.get() else { return null() };
    if id.is_null() {
        return null();
    }
    match CStr::from_ptr(id) {
        id if id == CLAP_EXT_THREAD_CHECK => (&raw const THREAD_CHECK).cast(),
        id if id == CLAP_EXT_PARAMS => {
            let Some(&params) = original(host, id.as_ptr()).cast::<clap_host_params>().as_ref() else { return null() };
            static PARAMS: OnceLock<clap_host_params> = OnceLock::new();
            let _ = HOST_PARAMS.set(params);
            (&raw const *PARAMS.get_or_init(|| clap_host_params { rescan: Some(rescan), ..params })).cast()
        }
        id => original(host, id.as_ptr()),
    }
}

/// Starting counts as the main thread's work wherever it happens: the plugin reports its latency then, which does not
/// touch the window and cannot wait (see `clap_entry::activate`).
unsafe extern "C" fn is_main_thread(_host: *const clap_host) -> bool {
    pthread_main_np() != 0 || TASK.get() == Task::Starting
}

unsafe extern "C" fn is_audio_thread(_host: *const clap_host) -> bool {
    pthread_main_np() == 0
}

/// Whatever a host may be loading a session with. Once the converter has let go of its lock, the host hears of the new
/// values, on whichever thread this is, because it may ask for them at once.
unsafe fn loading<T>(work: impl FnOnce() -> T) -> T {
    let result = on_this_thread(Task::Loading, work);
    let host = LOADED.take();
    if !host.is_null() {
        if let Some(rescan) = HOST_PARAMS.get().and_then(|params| params.rescan) {
            rescan(host, CLAP_PARAM_RESCAN_VALUES);
        }
    }
    result
}

/// nice-plug wants the host to look at the values, which it only does after a session. On the main thread that is still
/// inside [`loading`]. After loading on another one it comes with the news for the window, when the host knows already.
unsafe extern "C" fn rescan(host: *const clap_host, _flags: u32) {
    if TASK.get() == Task::Loading {
        LOADED.set(host);
    }
}

/// nice-plug has left something for the main thread to do.
unsafe extern "C" fn request_callback(host: *const clap_host) {
    if let Some(original) = REQUEST_CALLBACK.get() {
        original(host);
    }
    if TASK.get() == Task::Loading {
        LOADED.set(host);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clap_entry::tests::{new_plugin, Calls};
    use clap_sys::ext::state::{clap_plugin_state, CLAP_EXT_STATE};
    use clap_sys::stream::{clap_istream, clap_ostream};
    use spatializer_engine::{Engine, RoomConfig, RoomKind, Settings};
    use std::io::Read;
    use std::slice::{from_raw_parts, from_raw_parts_mut};

    #[test]
    fn the_tail_is_reported() {
        unsafe {
            let interface: *const Interface = SpatializerAudioUnitFactory([0u32; 5].as_ptr().cast()).cast();
            let lookup = (*interface).lookup.unwrap();
            let info = transmute::<Method, GetPropertyInfo>(lookup(GET_PROPERTY_INFO).unwrap());
            let get = transmute::<Method, GetProperty>(lookup(GET_PROPERTY).unwrap());
            let unit = std::ptr::null_mut();

            let (mut size, mut writable) = (0, 1);
            assert_eq!(info(unit, TAIL_TIME, GLOBAL_SCOPE, 0, &mut size, &mut writable), 0);
            assert_eq!((size, writable), (8, 0));
            let mut tail = 0f64;
            assert_eq!(get(unit, TAIL_TIME, GLOBAL_SCOPE, 0, (&raw mut tail).cast(), &mut size), 0);
            assert_eq!(tail, TAIL);
            assert_eq!(get(unit, TAIL_TIME, GLOBAL_SCOPE + 1, 0, (&raw mut tail).cast(), &mut size), INVALID_SCOPE);
            size = 4;
            assert_eq!(get(unit, TAIL_TIME, GLOBAL_SCOPE, 0, (&raw mut tail).cast(), &mut size), INVALID_PARAMETER);

            // Everything else, such as rendering (14), is still the converter's.
            assert!(lookup(14).is_some() && lookup(999).is_none());
        }
    }

    unsafe extern "C" fn write(stream: *const clap_ostream, data: *const c_void, size: u64) -> i64 {
        let session: *mut Vec<u8> = (*stream).ctx.cast();
        (*session).extend_from_slice(from_raw_parts(data.cast(), size as usize));
        size as i64
    }
    unsafe extern "C" fn read(stream: *const clap_istream, data: *mut c_void, size: u64) -> i64 {
        let rest: *mut &[u8] = (*stream).ctx.cast();
        (*rest).read(from_raw_parts_mut(data.cast(), size as usize)).unwrap() as i64
    }

    /// Windows belong to the main thread, but what the host waits for has to happen at once.
    #[test]
    fn a_session_may_come_on_any_thread() {
        let on_another_thread = || unsafe {
            let calls = Calls::default();
            let host = calls.host(CONVERTER);
            let plugin = new_plugin(&host);
            calls.take();
            assert!((*plugin).activate.unwrap()(plugin, 48_000.0, 1, 512));
            assert_eq!(calls.take(), [0, 0, 1, 0], "starting has to be complete");

            let state: *const clap_plugin_state =
                (*plugin).get_extension.unwrap()(plugin, CLAP_EXT_STATE.as_ptr()).cast();
            let mut session = Vec::<u8>::new();
            let output = clap_ostream { ctx: (&raw mut session).cast(), write: Some(write) };
            assert!((*state).save.unwrap()(plugin, &output));
            assert_eq!(calls.take(), [0, 0, 0, 0]);

            let mut rest = session.as_slice();
            let input = clap_istream { ctx: (&raw mut rest).cast(), read: Some(read) };
            let loaded = loading(|| {
                let loaded = (*state).load.unwrap()(plugin, &input);
                assert_eq!(calls.take(), [0, 1, 0, 0], "the converter still holds its lock");
                loaded
            });
            assert!(loaded && rest.is_empty());
            assert_eq!(calls.take(), [0, 0, 0, 1], "the values at once");
            (*plugin).on_main_thread.unwrap()(plugin);
            assert_eq!(calls.take(), [0, 0, 0, 0], "the window later");
            (*plugin).deactivate.unwrap()(plugin);
            (*plugin).destroy.unwrap()(plugin);
        };
        std::thread::scope(|scope| scope.spawn(on_another_thread).join().unwrap());
    }

    #[test]
    fn no_room_rings_longer() {
        for kind in [RoomKind::Off, RoomKind::Studio, RoomKind::Living, RoomKind::Chamber, RoomKind::Hall] {
            let mut engine = Engine::new(48_000.0, 2);
            let settings = Settings { room: RoomConfig { kind, size: 2.0, decay: 2.0 }, ..Settings::default() };
            let (silence, mut left, mut right) = ([0.0; 4096], [0.0; 4096], [0.0; 4096]);
            engine.process(&settings, &[&silence, &silence], &mut left, &mut right);
            let seconds = engine.tail() as f64 / 48_000.0;
            println!("{kind:?}: {seconds:.1} s");
            assert!(seconds < TAIL, "{kind:?} rings for {seconds} s");
        }
    }
}
