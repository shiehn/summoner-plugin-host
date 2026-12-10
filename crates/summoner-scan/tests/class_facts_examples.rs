//! `summoner_scan::class_facts`'s examples, one test per row of its specification's table, each asserting the
//! whole result.
#![allow(clippy::field_reassign_with_default)]

use summoner_proto::plugin::{AuClass, PluginKey, ScanClass, ScanSource, Vst3Class};
use summoner_scan::class_facts::{ClassFacts, NotAPlugin, class_facts};

/// `5341534c4c4142010000005000000000`'s bytes.
const LAB_CLASS_ID: [u8; 16] = [
    0x53, 0x41, 0x53, 0x4c, 0x4c, 0x41, 0x42, 0x01, 0x00, 0x00, 0x00, 0x50, 0x00, 0x00, 0x00, 0x00,
];

/// The lab gain's raw facts: the table's first row.
fn gain() -> Vst3Class {
    let mut c = Vst3Class::default();
    c.path = "/lab/Lab Gain.vst3".into();
    c.bundle_mtime_ms = 1_763_500_000_000;
    c.source = Some(ScanSource::Factory);
    c.class_id = "5341534c4c4142010000005000000000".into();
    c.category = "Audio Module Class".into();
    c.name = " Lab Gain ".into();
    c.categories = vec!["Fx".into(), "Dynamics".into()];
    c.vendor = "Lab".into();
    c.class_vendor = None;
    c.version = "1.0.0".into();
    c.sdk_version = "VST 3.8.0".into();
    c.instantiated = Some(true);
    c.inputs = Some(2);
    c.outputs = Some(2);
    c
}

/// The lab gain's facts.
fn gain_facts() -> ClassFacts {
    ClassFacts {
        key: PluginKey::Vst3 {
            class_id: LAB_CLASS_ID,
        },
        path: "/lab/Lab Gain.vst3".into(),
        name: "Lab Gain".into(),
        vendor: "Lab".into(),
        version: "1.0.0".into(),
        category: "Fx|Dynamics".into(),
        is_instrument: false,
        inputs: Some(2),
        outputs: Some(2),
    }
}

fn vst3(c: Vst3Class) -> Result<ClassFacts, NotAPlugin> {
    class_facts(&ScanClass::Vst3(c))
}

/// An Audio Unit entry's raw facts.
fn au_entry(codes: &str, component_name: &str, au_version: Option<u32>) -> AuClass {
    let mut c = AuClass::default();
    c.path = "/lab/Maker.component".into();
    c.bundle_mtime_ms = 1_763_500_000_000;
    c.entry = Some(0);
    c.au_codes = codes.into();
    c.component_name = component_name.into();
    c.au_version = au_version;
    c.inputs = Some(2);
    c.outputs = Some(2);
    c
}

fn au(c: AuClass) -> Result<ClassFacts, NotAPlugin> {
    class_facts(&ScanClass::Au(c))
}

#[test]
fn a_vst3_effect_gives_its_cleaned_facts() {
    assert_eq!(vst3(gain()), Ok(gain_facts()));
}

#[test]
fn the_class_vendor_wins_over_the_factory_vendor() {
    let mut c = gain();
    c.class_vendor = Some("Lab Audio".into());
    let mut want = gain_facts();
    want.vendor = "Lab Audio".into();
    assert_eq!(vst3(c), Ok(want));
}

#[test]
fn an_instrument_sub_category_inside_a_piece_makes_an_instrument() {
    let mut c = gain();
    c.categories = vec!["Instrument|Synth".into()];
    let mut want = gain_facts();
    want.category = "Instrument|Synth".into();
    want.is_instrument = true;
    assert_eq!(vst3(c), Ok(want));
}

#[test]
fn the_instrument_sub_category_is_matched_without_case() {
    let mut c = gain();
    c.categories = vec!["instrument".into()];
    let mut want = gain_facts();
    want.category = "instrument".into();
    want.is_instrument = true;
    assert_eq!(vst3(c), Ok(want));
}

#[test]
fn a_blank_sub_category_is_dropped() {
    let mut c = gain();
    c.categories = vec![" ".into(), "Fx".into()];
    let mut want = gain_facts();
    want.category = "Fx".into();
    assert_eq!(vst3(c), Ok(want));
}

#[test]
fn a_controller_class_is_another_category() {
    let mut c = gain();
    c.category = "Component Controller Class".into();
    assert_eq!(vst3(c), Err(NotAPlugin::OtherCategory));
}

#[test]
fn a_class_the_scan_could_not_create_is_not_created() {
    let mut c = gain();
    c.instantiated = Some(false);
    assert_eq!(vst3(c), Err(NotAPlugin::NotCreated));
}

#[test]
fn a_blank_name_is_no_name() {
    let mut c = gain();
    c.name = "  ".into();
    assert_eq!(vst3(c), Err(NotAPlugin::NoName));
}

#[test]
fn an_all_zero_class_id_is_a_bad_key() {
    let mut c = gain();
    c.class_id = "0".repeat(32);
    assert_eq!(
        vst3(c),
        Err(NotAPlugin::BadKey("the class id is all zeros".into()))
    );
}

#[test]
fn an_au_instrument_splits_its_component_name() {
    let c = au_entry(
        "61756d75-4d6b5237-4d6b7231",
        "Maker Audio: Synth 7",
        Some(0x0007_0A02),
    );
    let want = ClassFacts {
        key: PluginKey::Au {
            codes: [0x6175_6d75, 0x4d6b_5237, 0x4d6b_7231],
        },
        path: "/lab/Maker.component".into(),
        name: "Synth 7".into(),
        vendor: "Maker Audio".into(),
        version: "7.10.2".into(),
        category: "Instrument".into(),
        is_instrument: true,
        inputs: Some(2),
        outputs: Some(2),
    };
    assert_eq!(au(c), Ok(want));
}

#[test]
fn an_au_name_without_a_colon_takes_the_manufacturer_code_as_vendor() {
    let c = au_entry("61756678-78615243-786c6e41", "Tape-20", Some(0x0001_0000));
    let want = ClassFacts {
        key: PluginKey::Au {
            codes: [0x6175_6678, 0x7861_5243, 0x786c_6e41],
        },
        path: "/lab/Maker.component".into(),
        name: "Tape-20".into(),
        vendor: "xlnA".into(),
        version: "1.0.0".into(),
        category: "Effect".into(),
        is_instrument: false,
        inputs: Some(2),
        outputs: Some(2),
    };
    assert_eq!(au(c), Ok(want));
}

#[test]
fn an_au_name_with_nothing_after_its_colon_is_no_name() {
    let c = au_entry("61756d75-4d6b5237-4d6b7231", "Maker:", Some(0x0001_0000));
    assert_eq!(au(c), Err(NotAPlugin::NoName));
}

#[test]
fn a_refused_au_entry_keeps_the_scans_reason() {
    let mut c = au_entry("61756678-534c3a61-5361534c", "Maker: Bad", None);
    c.refused = Some("codes".into());
    assert_eq!(au(c), Err(NotAPlugin::Refused("codes".into())));
}
