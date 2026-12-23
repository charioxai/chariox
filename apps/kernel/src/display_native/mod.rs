//! MP-08/MP-10/MP-11: kernel-owned Linux capture/codec worker. Node supplies
//! admitted control and trusted CDP fences; no pixels traverse its motion loop.
mod below;
mod direct;
mod exact;
mod ffi;
mod inventory;
mod raster;
mod sessions;
mod worker;
pub(crate) use crate::RASTER_SLOT_NAMES;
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
    match unsafe { ffi::cx_codec_probe_status() } {
        0 => Ok(()),
        2 => Err("MP-08/MP-10: native codec incompatible".into()),
        _ => Err("MP-08/MP-10: native codec unavailable".into()),
    }
}
pub fn inventory() -> Result<(), String> {
    worker::inventory()
}
pub fn run() -> Result<(), String> {
    worker::run()
}

#[cfg(test)]
mod tests;
