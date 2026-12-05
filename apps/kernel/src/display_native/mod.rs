//! MP-08/MP-10/MP-11: kernel-owned Linux capture/codec worker. Node supplies
//! admitted control and trusted CDP fences; no pixels traverse its motion loop.
mod direct;
mod exact;
mod ffi;
mod inventory;
mod raster;
mod sessions;
mod worker;
pub(crate) use crate::runtime::browser_controller_process::RASTER_SLOT_NAMES;
pub fn codec_decoder_library() -> &'static str {
    unsafe { std::ffi::CStr::from_ptr(ffi::cx_codec_decoder_library()) }
        .to_str()
        .expect("static decoder library")
}
pub fn codec_probe_report() -> String {
    unsafe { std::ffi::CStr::from_ptr(ffi::cx_codec_probe_report()) }
        .to_string_lossy()
        .into_owned()
}
pub fn probe_codec() -> Result<(), String> {
    if unsafe { ffi::cx_codec_available() } == 0 {
        return Err("MP-08/MP-10: native codec unavailable".into());
    }
    Ok(())
}
/// `--display-native-codec-probe`: loads the codec in a child of this same kernel (`--display-native-codec-load`) with
/// the browser worker's environment and stops it at its deadline; returns the exit status for the probe's caller.
pub fn probe_codec_bounded() -> i32 {
    use crate::runtime::browser_controller_process::native_codec::{
        run_native_codec_probe, NATIVE_CODEC_PROBE_DEADLINE,
    };
    use std::io::Write as _;
    let executable = match std::env::current_exe() {
        Ok(executable) => executable,
        Err(error) => {
            eprintln!("MD-DISPLAY: native codec probe could not run: {error}");
            return 1;
        }
    };
    let mut load = std::process::Command::new(executable);
    load.arg("--display-native-codec-load");
    let (status, stdout, stderr) =
        run_native_codec_probe(load, std::env::vars_os(), NATIVE_CODEC_PROBE_DEADLINE);
    let _ = std::io::stdout().write_all(&stdout);
    let _ = std::io::stderr().write_all(&stderr);
    status
}
pub fn inventory() -> Result<(), String> {
    worker::inventory()
}
pub fn run() -> Result<(), String> {
    worker::run()
}

#[cfg(test)]
mod tests;
