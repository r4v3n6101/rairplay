//! AirPlay receiver with one set of dynamic source pads per control connection.

use std::sync::LazyLock;

use gst::{glib, prelude::*};

mod imp;
mod media;
mod pad;
mod server;

glib::wrapper! {
    pub struct RairplaySrc(ObjectSubclass<imp::RairplaySrc>) @extends gst::Bin, gst::Element, gst::Object;
}

gst::plugin_define!(
    rairplay,
    env!("CARGO_PKG_DESCRIPTION"),
    plugin_init,
    env!("CARGO_PKG_VERSION"),
    "GPL",
    env!("CARGO_PKG_NAME"),
    env!("CARGO_PKG_NAME"),
    env!("CARGO_PKG_REPOSITORY")
);

static CAT: LazyLock<gst::DebugCategory> = LazyLock::new(|| {
    gst::DebugCategory::new(
        "rairplaysrc",
        gst::DebugColorFlags::empty(),
        Some("AirPlay receiver"),
    )
});

fn plugin_init(plugin: &gst::Plugin) -> Result<(), glib::BoolError> {
    gst::Element::register(
        Some(plugin),
        "rairplaysrc",
        gst::Rank::NONE,
        RairplaySrc::static_type(),
    )
}
