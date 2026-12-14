//! Common GStreamer ghost-pad callbacks and bin lifecycle.

use gst::{glib, prelude::*};

pub fn builder(
    template: &gst::PadTemplate,
    group: gst::GroupId,
    stream_id: String,
    send_eos: bool,
) -> gst::PadBuilder<gst::GhostPad> {
    gst::GhostPad::builder_from_template(template)
        .proxy_pad_chain_function(|pad, parent, buffer| {
            allow_unlinked(gst::ProxyPad::chain_default(pad, parent, buffer))
        })
        .proxy_pad_chain_list_function(|pad, parent, list| {
            allow_unlinked(gst::ProxyPad::chain_list_default(pad, parent, list))
        })
        .proxy_pad_event_function(move |proxy, parent, event| {
            let event = match event.view() {
                gst::EventView::StreamStart(start) => gst::event::StreamStart::builder(&stream_id)
                    .seqnum(start.seqnum())
                    .flags(start.stream_flags())
                    .group_id(group)
                    .build(),
                _ => event,
            };
            let eos = event.type_() == gst::EventType::Eos;
            // A persistent player can reuse its sinks after the old pad drains.
            let handled = (eos && !send_eos) || gst::Pad::event_default(proxy, parent, event);
            if eos && let Some(pad) = proxy.internal() {
                schedule_remove(&pad);
            }
            handled
        })
}

pub fn attach(
    src: &gst::Bin,
    child: &gst::Element,
    pad: &gst::GhostPad,
) -> Result<(), glib::BoolError> {
    src.add(child)?;
    link(src, child, pad).inspect_err(|_| detach(src, pad.upcast_ref(), child))
}

pub fn schedule_remove(pad: &gst::ProxyPad) {
    if let Some(src) = pad.parent_element() {
        let pad = pad.clone();
        src.call_async(move |_| remove(pad.upcast_ref()));
    }
}

pub fn remove(pad: &gst::Pad) {
    if let Some(src) = pad.parent_element().and_downcast::<gst::Bin>()
        && let Some(ghost) = pad.downcast_ref::<gst::GhostPad>()
        && let Some(target) = ghost.target()
        && let Some(child) = target.parent_element()
    {
        detach(&src, pad, &child);
    }
}

fn link(src: &gst::Bin, child: &gst::Element, pad: &gst::GhostPad) -> Result<(), glib::BoolError> {
    // Adding a child unlinks its pads. Set the target once it has a parent.
    let output = child
        .static_pad("src")
        .ok_or_else(|| glib::bool_error!("Missing src pad"))?;
    pad.set_target(Some(&output))?;
    pad.set_active(true)?;
    // Once the pad is visible, shutdown can remove its child immediately.
    child.sync_state_with_parent()?;
    src.add_pad(pad)
}

fn allow_unlinked(
    flow: Result<gst::FlowSuccess, gst::FlowError>,
) -> Result<gst::FlowSuccess, gst::FlowError> {
    match flow {
        Err(gst::FlowError::NotLinked) => Ok(gst::FlowSuccess::Ok),
        other => other,
    }
}

fn detach(src: &gst::Bin, pad: &gst::Pad, child: &gst::Element) {
    // EOS and receiver shutdown can both request removal of the same child.
    if !child.set_locked_state(true) {
        return;
    }
    let _ = child.set_state(gst::State::Null);
    let _ = pad.set_active(false);
    let _ = src.remove(child);
    if pad.parent().is_some() {
        let _ = src.remove_pad(pad);
    }
}
