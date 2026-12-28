use std::{ffi::c_void, mem, ptr};

use objc2::{Encoding, RefEncode, msg_send, rc::Retained};
use objc2_avf_audio::{AVAudioIONode, AVAudioInputNode};
use objc2_foundation::NSString;

use crate::{
    error::{ErrorKind, RecorderError},
    options::InputDevice,
};

const SYSTEM: u32 = 1;
const DEVICES: u32 = u32::from_be_bytes(*b"dev#");
const DEFAULT_INPUT: u32 = u32::from_be_bytes(*b"dIn ");
const STREAMS: u32 = u32::from_be_bytes(*b"stm#");
const UID: u32 = u32::from_be_bytes(*b"uid ");
const NAME: u32 = u32::from_be_bytes(*b"lnam");
const GLOBAL: u32 = u32::from_be_bytes(*b"glob");
const INPUT: u32 = u32::from_be_bytes(*b"inpt");
const CURRENT_DEVICE: u32 = 2000;

#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

#[repr(C)]
struct ComponentInstance {
    _opaque: [u8; 0],
}

// SAFETY: the encoding of AudioUnit, a pointer to this opaque struct.
unsafe impl RefEncode for ComponentInstance {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct(
        "ComponentInstanceRecord",
        &[Encoding::Array(1, &Encoding::LongLong)],
    ));
}

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyDataSize(
        object: u32,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
    ) -> i32;

    fn AudioObjectGetPropertyData(
        object: u32,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> i32;
}

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioUnitSetProperty(
        unit: *mut ComponentInstance,
        property: u32,
        scope: u32,
        element: u32,
        data: *const c_void,
        size: u32,
    ) -> i32;
}

fn refused(status: i32) -> RecorderError {
    RecorderError::new(ErrorKind::Backend).with_status(i64::from(status))
}

fn size_of(object: u32, selector: u32, scope: u32) -> Result<u32, RecorderError> {
    let address = Address {
        selector,
        scope,
        element: 0,
    };
    let mut size = 0;
    // SAFETY: the address and the size outlive the call, and there is no qualifier.
    let status =
        unsafe { AudioObjectGetPropertyDataSize(object, &address, 0, ptr::null(), &mut size) };
    match status {
        0 => Ok(size),
        status => Err(refused(status)),
    }
}

fn read<T>(object: u32, selector: u32, into: &mut [T]) -> Result<usize, RecorderError> {
    let address = Address {
        selector,
        scope: GLOBAL,
        element: 0,
    };
    let mut size = u32::try_from(mem::size_of_val(into)).unwrap_or(u32::MAX);
    // SAFETY: `into` holds `size` bytes, and every property read here is plain data of type T.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            &address,
            0,
            ptr::null(),
            &mut size,
            into.as_mut_ptr().cast(),
        )
    };
    match status {
        0 => Ok(size as usize / mem::size_of::<T>().max(1)),
        status => Err(refused(status)),
    }
}

fn text(device: u32, selector: u32) -> Option<String> {
    let mut value = [ptr::null_mut::<NSString>()];
    read(device, selector, &mut value).ok()?;
    // SAFETY: the property is a CFString the caller owns, which is toll-free bridged to NSString.
    let value = unsafe { Retained::from_raw(value[0]) }?;
    Some(value.to_string())
}

struct Device {
    id: u32,
    uid: String,
    name: Option<String>,
}

fn inputs() -> Result<Vec<Device>, RecorderError> {
    let size = size_of(SYSTEM, DEVICES, GLOBAL)?;
    let mut ids = vec![0u32; size as usize / mem::size_of::<u32>()];
    let count = read(SYSTEM, DEVICES, &mut ids)?;
    ids.truncate(count);
    let mut chosen = [0u32];
    let chosen = read(SYSTEM, DEFAULT_INPUT, &mut chosen).map(|_| chosen[0]);
    let mut found: Vec<Device> = ids
        .into_iter()
        .filter(|id| size_of(*id, STREAMS, INPUT).is_ok_and(|size| size > 0))
        .filter_map(|id| {
            let uid = text(id, UID)?;
            (!uid.starts_with("CADefaultDeviceAggregate")).then(|| Device {
                id,
                uid,
                name: text(id, NAME),
            })
        })
        .collect();
    found.sort_by_key(|device| chosen.as_ref() != Ok(&device.id));
    Ok(found)
}

pub(super) fn list() -> Result<Vec<InputDevice>, RecorderError> {
    Ok(inputs()?
        .into_iter()
        .map(|device| InputDevice {
            id: device.uid,
            label: device.name,
        })
        .collect())
}

pub(super) fn find(uid: &str) -> Result<u32, RecorderError> {
    inputs()?
        .into_iter()
        .find(|device| device.uid == uid)
        .map(|device| device.id)
        .ok_or_else(|| RecorderError::new(ErrorKind::NotAvailable))
}

fn unit_of(node: &AVAudioIONode) -> *mut ComponentInstance {
    // SAFETY: `audioUnit` is a property of AVAudioIONode that returns the node's AudioUnit.
    unsafe { msg_send![node, audioUnit] }
}

pub(super) fn select(node: &AVAudioInputNode, device: u32) -> Result<(), RecorderError> {
    let unit = unit_of(node);
    if unit.is_null() {
        return Err(RecorderError::new(ErrorKind::NotAvailable));
    }
    // SAFETY: the unit belongs to the live node, and the value is an AudioDeviceID.
    let status = unsafe {
        AudioUnitSetProperty(
            unit,
            CURRENT_DEVICE,
            0,
            0,
            (&raw const device).cast(),
            u32::try_from(mem::size_of::<u32>()).unwrap_or(4),
        )
    };
    match status {
        0 => Ok(()),
        status => Err(refused(status)),
    }
}

#[cfg(test)]
mod tests {
    use objc2_avf_audio::AVAudioEngine;

    use super::*;

    #[test]
    fn a_node_hands_over_its_audio_unit() {
        // SAFETY: a fresh engine and its own output node, which needs no microphone.
        let (engine, output) = unsafe {
            let engine = AVAudioEngine::new();
            let output = engine.outputNode();
            (engine, output)
        };
        let _ = unit_of(&output);
        drop(engine);
    }

    #[test]
    fn listed_devices_have_their_own_ids_and_an_unknown_one_is_refused() {
        let devices = list().unwrap();
        let mut ids: Vec<_> = devices.iter().map(|device| device.id.clone()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), devices.len());
        assert!(!ids.iter().any(|id| id == "default-input"));
        assert_eq!(
            find("no-such-device").unwrap_err().kind(),
            ErrorKind::NotAvailable
        );
    }
}
