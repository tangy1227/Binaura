//! The entry point for CLAP hosts and, through `clap-wrapper`, for the Audio Unit.
//!
//! It does what `nice_export_clap!` does, plus two things nice-plug 0.4.2 cannot:
//! - A host may ask for a mono or stereo input directly (`clap.configurable-audio-ports`). The Audio Unit depends on
//!   it. Without it Logic and GarageBand would offer the plugin on stereo tracks only.
//! - The host hears of the latency before the plugin runs and not after, see [`activate`].

use std::ffi::{c_char, c_void, CStr};
use std::mem::zeroed;
use std::ptr::null;
use std::sync::{Arc, OnceLock};

use clap_sys::ext::audio_ports::{
    clap_audio_port_info, clap_plugin_audio_ports, CLAP_EXT_AUDIO_PORTS, CLAP_PORT_MONO, CLAP_PORT_STEREO,
};
use clap_sys::ext::audio_ports_config::{clap_plugin_audio_ports_config, CLAP_EXT_AUDIO_PORTS_CONFIG};
use clap_sys::ext::configurable_audio_ports::{
    clap_audio_port_configuration_request, clap_plugin_configurable_audio_ports, CLAP_EXT_CONFIGURABLE_AUDIO_PORTS,
    CLAP_EXT_CONFIGURABLE_AUDIO_PORTS_COMPAT,
};
use nice_plug::prelude::Plugin;
use nice_plug::wrapper::clap::{
    clap_host, clap_plugin, clap_plugin_descriptor, clap_plugin_entry, clap_plugin_factory, PluginDescriptor, Wrapper,
    CLAP_PLUGIN_FACTORY_ID, CLAP_VERSION,
};
use nice_plug::wrapper::setup_logger;

use spatializer_engine::Engine;

use crate::Spatializer;

type GetExtension = unsafe extern "C" fn(*const clap_plugin, *const c_char) -> *const c_void;
type Activate = unsafe extern "C" fn(*const clap_plugin, f64, u32, u32) -> bool;

#[unsafe(no_mangle)]
#[used]
pub static clap_entry: clap_plugin_entry = clap_plugin_entry {
    clap_version: CLAP_VERSION,
    init: Some(init),
    deinit: Some(deinit),
    get_factory: Some(get_factory),
};

static FACTORY: clap_plugin_factory = clap_plugin_factory {
    get_plugin_count: Some(plugin_count),
    get_plugin_descriptor: Some(plugin_descriptor),
    create_plugin: Some(create_plugin),
};

static CONFIGURABLE_PORTS: clap_plugin_configurable_audio_ports = clap_plugin_configurable_audio_ports {
    can_apply_configuration: Some(can_apply),
    apply_configuration: Some(apply),
};

// nice-plug's own functions, the same for every instance.
static GET_EXTENSION: OnceLock<GetExtension> = OnceLock::new();
static ACTIVATE: OnceLock<Activate> = OnceLock::new();

fn descriptor() -> &'static PluginDescriptor {
    static DESCRIPTOR: OnceLock<PluginDescriptor> = OnceLock::new();
    DESCRIPTOR.get_or_init(PluginDescriptor::for_plugin::<Spatializer>)
}

unsafe extern "C" fn init(_path: *const c_char) -> bool {
    setup_logger::<Spatializer>();
    true
}

unsafe extern "C" fn deinit() {}

unsafe extern "C" fn get_factory(id: *const c_char) -> *const c_void {
    if !id.is_null() && CStr::from_ptr(id) == CLAP_PLUGIN_FACTORY_ID {
        (&raw const FACTORY).cast()
    } else {
        null()
    }
}

unsafe extern "C" fn plugin_count(_factory: *const clap_plugin_factory) -> u32 {
    1
}

unsafe extern "C" fn plugin_descriptor(
    _factory: *const clap_plugin_factory,
    index: u32,
) -> *const clap_plugin_descriptor {
    if index == 0 {
        descriptor().clap_plugin_descriptor()
    } else {
        null()
    }
}

unsafe extern "C" fn create_plugin(
    _factory: *const clap_plugin_factory,
    host: *const clap_host,
    id: *const c_char,
) -> *const clap_plugin {
    if id.is_null() || CStr::from_ptr(id) != descriptor().clap_id() {
        return null();
    }
    // The wrapper turns this pointer back into an `Arc` when the host destroys the plugin.
    let plugin = (*Arc::into_raw(Wrapper::<Spatializer>::new(host))).clap_plugin.as_ptr();
    if let Some(original) = (*plugin).get_extension {
        let _ = GET_EXTENSION.set(original);
        (*plugin).get_extension = Some(get_extension);
    }
    if let Some(original) = (*plugin).activate {
        let _ = ACTIVATE.set(original);
        (*plugin).activate = Some(activate);
    }
    #[cfg(target_os = "macos")]
    crate::audio_unit::correct_main_thread(host);
    plugin
}

unsafe extern "C" fn get_extension(plugin: *const clap_plugin, id: *const c_char) -> *const c_void {
    if !id.is_null()
        && [CLAP_EXT_CONFIGURABLE_AUDIO_PORTS, CLAP_EXT_CONFIGURABLE_AUDIO_PORTS_COMPAT].contains(&CStr::from_ptr(id))
    {
        return (&raw const CONFIGURABLE_PORTS).cast();
    }
    GET_EXTENSION.get().map_or(null(), |original| original(plugin, id))
}

/// nice-plug reports the latency once the plugin is running. By the rules of CLAP that is too late: the host has to
/// stop the plugin and start it again, which leaves a hole in the sound, in a fast export about half a second long.
/// So the host hears it here first, and nice-plug has no news for it later.
unsafe extern "C" fn activate(plugin: *const clap_plugin, rate: f64, min: u32, max: u32) -> bool {
    let wrapper = plugin.as_ref().and_then(|plugin| plugin.plugin_data.cast::<Wrapper<Spatializer>>().as_ref());
    let (Some(wrapper), Some(original)) = (wrapper, ACTIVATE.get()) else { return false };
    let start = || {
        if Engine::RATES.contains(&(rate as f32)) {
            wrapper.set_latency_samples(crate::latency(rate as f32) as u32);
        }
        original(plugin, rate, min, max)
    };
    #[cfg(target_os = "macos")]
    let start = || crate::audio_unit::on_this_thread(crate::audio_unit::Task::Starting, start);
    start()
}

unsafe extern "C" fn can_apply(
    plugin: *const clap_plugin,
    requests: *const clap_audio_port_configuration_request,
    count: u32,
) -> bool {
    requested_layout(plugin, requests, count).is_some()
}

unsafe extern "C" fn apply(
    plugin: *const clap_plugin,
    requests: *const clap_audio_port_configuration_request,
    count: u32,
) -> bool {
    let Some(layout) = requested_layout(plugin, requests, count) else { return false };
    let configs: *const clap_plugin_audio_ports_config =
        get_extension(plugin, CLAP_EXT_AUDIO_PORTS_CONFIG.as_ptr()).cast();
    match configs.as_ref().and_then(|configs| configs.select) {
        Some(select) => select(plugin, layout),
        None => false,
    }
}

/// Which of [`Plugin::AUDIO_IO_LAYOUTS`] the ports would have after these requests. A port nobody asks about
/// stays as it is.
unsafe fn requested_layout(
    plugin: *const clap_plugin,
    requests: *const clap_audio_port_configuration_request,
    count: u32,
) -> Option<u32> {
    if plugin.is_null() || (requests.is_null() && count > 0) {
        return None;
    }
    let ports: *const clap_plugin_audio_ports = get_extension(plugin, CLAP_EXT_AUDIO_PORTS.as_ptr()).cast();
    let get = ports.as_ref()?.get?;
    let channels_now = |is_input| {
        let mut port: clap_audio_port_info = zeroed();
        get(plugin, 0, is_input, &mut port).then_some(port.channel_count)
    };
    let (mut input, mut output) = (channels_now(true)?, channels_now(false)?);
    for request in (0..count as usize).map(|i| &*requests.add(i)) {
        let known_type = request.port_type.is_null()
            || match request.channel_count {
                1 => CStr::from_ptr(request.port_type) == CLAP_PORT_MONO,
                2 => CStr::from_ptr(request.port_type) == CLAP_PORT_STEREO,
                _ => false,
            };
        if request.port_index != 0 || !known_type {
            return None;
        }
        *(if request.is_input { &mut input } else { &mut output }) = request.channel_count;
    }
    let is_layout = |main: Option<std::num::NonZeroU32>, channels| main.map_or(0, |n| n.get()) == channels;
    Spatializer::AUDIO_IO_LAYOUTS
        .iter()
        .position(|l| is_layout(l.main_input_channels, input) && is_layout(l.main_output_channels, output))
        .map(|i| i as u32)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use clap_sys::ext::latency::{clap_host_latency, clap_plugin_latency, CLAP_EXT_LATENCY};
    use clap_sys::ext::params::{clap_host_params, CLAP_EXT_PARAMS};
    use clap_sys::ext::thread_check::{clap_host_thread_check, CLAP_EXT_THREAD_CHECK};
    use std::cell::Cell;

    /// What the plugin has asked of a host since the last look.
    #[derive(Default)]
    pub struct Calls {
        restart: Cell<u32>,
        callback: Cell<u32>,
        latency: Cell<u32>,
        values: Cell<u32>,
    }

    impl Calls {
        /// Requests to stop and start again, for a callback on the main thread, to look at the latency, and at the
        /// parameters' values.
        pub fn take(&self) -> [u32; 4] {
            [self.restart.take(), self.callback.take(), self.latency.take(), self.values.take()]
        }

        /// Like the converter behind the Audio Unit, this host calls every thread the main one.
        pub fn host(&self, url: &'static CStr) -> clap_host {
            clap_host {
                clap_version: CLAP_VERSION,
                host_data: (&raw const *self).cast_mut().cast(),
                name: c"test".as_ptr(),
                vendor: c"".as_ptr(),
                url: url.as_ptr(),
                version: c"1".as_ptr(),
                get_extension: Some(host_extension),
                request_restart: Some(restart),
                request_process: Some(nothing),
                request_callback: Some(callback),
            }
        }
    }

    unsafe fn count(host: *const clap_host, which: impl Fn(&Calls) -> &Cell<u32>) {
        let count = which(&*(*host).host_data.cast());
        count.set(count.get() + 1);
    }
    unsafe extern "C" fn restart(host: *const clap_host) {
        count(host, |calls| &calls.restart);
    }
    unsafe extern "C" fn callback(host: *const clap_host) {
        count(host, |calls| &calls.callback);
    }
    unsafe extern "C" fn latency_changed(host: *const clap_host) {
        count(host, |calls| &calls.latency);
    }
    unsafe extern "C" fn values_changed(host: *const clap_host, _flags: u32) {
        count(host, |calls| &calls.values);
    }
    unsafe extern "C" fn nothing(_host: *const clap_host) {}
    unsafe extern "C" fn yes(_host: *const clap_host) -> bool {
        true
    }

    unsafe extern "C" fn host_extension(_host: *const clap_host, id: *const c_char) -> *const c_void {
        static THREADS: clap_host_thread_check =
            clap_host_thread_check { is_main_thread: Some(yes), is_audio_thread: Some(yes) };
        static LATENCY: clap_host_latency = clap_host_latency { changed: Some(latency_changed) };
        static PARAMS: clap_host_params =
            clap_host_params { rescan: Some(values_changed), clear: None, request_flush: Some(nothing) };
        match CStr::from_ptr(id) {
            id if id == CLAP_EXT_THREAD_CHECK => (&raw const THREADS).cast(),
            id if id == CLAP_EXT_LATENCY => (&raw const LATENCY).cast(),
            id if id == CLAP_EXT_PARAMS => (&raw const PARAMS).cast(),
            _ => null(),
        }
    }

    pub unsafe fn new_plugin(host: &clap_host) -> *const clap_plugin {
        let factory: *const clap_plugin_factory = get_factory(CLAP_PLUGIN_FACTORY_ID.as_ptr()).cast();
        assert_eq!((*factory).get_plugin_count.unwrap()(factory), 1);
        assert!((*factory).create_plugin.unwrap()(factory, host, c"another plugin".as_ptr()).is_null());
        let id = (*(*factory).get_plugin_descriptor.unwrap()(factory, 0)).id;
        let plugin = (*factory).create_plugin.unwrap()(factory, host, id);
        assert!((*plugin).init.unwrap()(plugin));
        plugin
    }

    /// Input and output channels as the host sees them.
    unsafe fn channels(plugin: *const clap_plugin) -> (u32, u32) {
        let ports: *const clap_plugin_audio_ports = get_extension(plugin, CLAP_EXT_AUDIO_PORTS.as_ptr()).cast();
        let count = |is_input| {
            assert_eq!((*ports).count.unwrap()(plugin, is_input), 1);
            let mut port: clap_audio_port_info = zeroed();
            assert!((*ports).get.unwrap()(plugin, 0, is_input, &mut port));
            port.channel_count
        };
        (count(true), count(false))
    }

    fn request(is_input: bool, channel_count: u32, port_type: Option<&'static CStr>) -> clap_audio_port_configuration_request {
        clap_audio_port_configuration_request {
            is_input,
            port_index: 0,
            channel_count,
            port_type: port_type.map_or(null(), CStr::as_ptr),
            port_details: null(),
        }
    }

    /// What the Audio Unit does to find out that the plugin works on mono tracks.
    #[test]
    fn a_host_can_ask_for_mono_or_stereo() {
        let calls = Calls::default();
        let host = calls.host(c"");
        unsafe {
            let plugin = new_plugin(&host);
            let get = (*plugin).get_extension.unwrap();

            let ports: *const clap_plugin_configurable_audio_ports =
                get(plugin, CLAP_EXT_CONFIGURABLE_AUDIO_PORTS.as_ptr()).cast();
            let can = |r: &[_]| (*ports).can_apply_configuration.unwrap()(plugin, r.as_ptr(), r.len() as u32);
            let apply = |r: &[_]| (*ports).apply_configuration.unwrap()(plugin, r.as_ptr(), r.len() as u32);
            assert_eq!(channels(plugin), (2, 2));

            let mono = [request(true, 1, Some(CLAP_PORT_MONO)), request(false, 2, Some(CLAP_PORT_STEREO))];
            assert!(can(&mono));
            assert_eq!(channels(plugin), (2, 2), "asking must not change anything");
            assert!(apply(&mono));
            assert_eq!(channels(plugin), (1, 2));

            // Refused as a whole, and the ports stay as they were.
            for (input, output) in [(1, 1), (2, 1), (6, 6), (0, 2), (3, 2)] {
                let wrong = [request(true, input, None), request(false, output, None)];
                assert!(!can(&wrong) && !apply(&wrong), "{input} to {output} channels");
            }
            assert!(!apply(&[request(true, 2, Some(c"ambisonic"))]));
            let mut side_chain = request(true, 2, None);
            side_chain.port_index = 1;
            assert!(!apply(&[side_chain]));
            assert_eq!(channels(plugin), (1, 2));

            // Only the input is mentioned.
            assert!(apply(&[request(true, 2, None)]));
            assert_eq!(channels(plugin), (2, 2));

            // Everything else still comes from nice-plug.
            assert!(!get(plugin, c"clap.params".as_ptr()).is_null());
            assert!(get(plugin, c"clap.nothing".as_ptr()).is_null());
            (*plugin).destroy.unwrap()(plugin);
        }
    }

    /// Otherwise the host would have to interrupt the sound to learn it.
    #[test]
    fn the_latency_is_known_before_the_start() {
        let calls = Calls::default();
        let host = calls.host(c"");
        unsafe {
            let plugin = new_plugin(&host);
            let latency: *const clap_plugin_latency =
                (*plugin).get_extension.unwrap()(plugin, CLAP_EXT_LATENCY.as_ptr()).cast();
            calls.take();
            // The host is told only if there is something new.
            for (rate, told) in [(48_000.0, 1), (48_000.0, 0), (96_000.0, 1), (44_100.0, 1)] {
                assert!((*plugin).activate.unwrap()(plugin, rate, 1, 512));
                assert_eq!(calls.take(), [0, 0, told, 0], "{rate} Hz");
                assert_eq!((*latency).get.unwrap()(plugin), crate::latency(rate as f32) as u32);
                (*plugin).deactivate.unwrap()(plugin);
            }
            assert!(!(*plugin).activate.unwrap()(plugin, 0.0, 1, 512));
            (*plugin).destroy.unwrap()(plugin);
        }
    }
}
