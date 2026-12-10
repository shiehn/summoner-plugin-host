//! A scanned plug-in class's key and display facts: its own identity and what a host shows, from the VST3 SDK's
//! class facts and Apple's Audio Unit component facts.
//!
//! Pure: no I/O, no state.

use summoner_proto::plugin::{AuClass, PluginKey, ScanClass, Vst3Class, au_code_bytes};

/// One class's key and display facts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassFacts {
    /// The plug-in's own identity.
    pub key: PluginKey,
    /// The bundle's path.
    pub path: String,
    /// The name a host shows.
    pub name: String,
    /// The vendor.
    pub vendor: String,
    /// The version text (may be empty).
    pub version: String,
    /// The category: sub-categories joined by `|`, or the Audio Unit's type name.
    pub category: String,
    /// Whether the class is an instrument.
    pub is_instrument: bool,
    /// Input channels, when the scan read them.
    pub inputs: Option<u32>,
    /// Output channels, when the scan read them.
    pub outputs: Option<u32>,
}

/// Why a class gives no facts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotAPlugin {
    /// A VST3 class of another category (a controller class, for one).
    OtherCategory,
    /// The scan tried to create the class's component and could not.
    NotCreated,
    /// The scan refused the Audio Unit entry (its reason, as the scan gave it).
    Refused(String),
    /// The class has no usable name.
    NoName,
    /// The key's text is not valid (why, in words).
    BadKey(String),
}

/// Turns one scanned class's raw facts into its key and display facts.
pub fn class_facts(class: &ScanClass) -> Result<ClassFacts, NotAPlugin> {
    match class {
        ScanClass::Vst3(c) => vst3_facts(c),
        ScanClass::Au(c) => au_facts(c),
        _ => Err(NotAPlugin::OtherCategory),
    }
}

// ---------------------------------------------------------------------------
// Text cleaning
// ---------------------------------------------------------------------------

/// True for U+0000..=U+001F and U+007F.
fn is_removed_control(ch: char) -> bool {
    (ch as u32) <= 0x1F || ch == '\u{7F}'
}

/// Removes every control character, then Unicode white space at both ends.
fn clean(text: &str) -> String {
    if text.chars().any(is_removed_control) {
        let stripped: String = text.chars().filter(|&c| !is_removed_control(c)).collect();
        stripped.trim().to_owned()
    } else {
        text.trim().to_owned()
    }
}

// ---------------------------------------------------------------------------
// VST3
// ---------------------------------------------------------------------------

const AUDIO_MODULE_CLASS: &str = "Audio Module Class";
const INSTRUMENT_SUBCATEGORY: &str = "Instrument";

fn vst3_facts(c: &Vst3Class) -> Result<ClassFacts, NotAPlugin> {
    // 1. Category.
    if c.category != AUDIO_MODULE_CLASS {
        return Err(NotAPlugin::OtherCategory);
    }

    // 2. Creation.
    if c.instantiated == Some(false) {
        return Err(NotAPlugin::NotCreated);
    }

    // 3. Key.
    let key = vst3_key(&c.class_id)?;

    // 4. Name.
    let name = clean(&c.name);
    if name.is_empty() {
        return Err(NotAPlugin::NoName);
    }

    // 5. Vendor.
    let vendor = match c.class_vendor.as_deref().map(clean) {
        Some(v) if !v.is_empty() => v,
        _ => clean(&c.vendor),
    };

    // 6. Version.
    let version = clean(&c.version);

    // 7 and 8. Category and instrument.
    let mut category = String::new();
    let mut is_instrument = false;
    for piece in c.categories.iter().flat_map(|s| s.split('|')) {
        let piece = clean(piece);
        if piece.is_empty() {
            continue;
        }
        if piece.eq_ignore_ascii_case(INSTRUMENT_SUBCATEGORY) {
            is_instrument = true;
        }
        if !category.is_empty() {
            category.push('|');
        }
        category.push_str(&piece);
    }

    // 9. Channels.
    Ok(ClassFacts {
        key,
        path: c.path.clone(),
        name,
        vendor,
        version,
        category,
        is_instrument,
        inputs: c.inputs,
        outputs: c.outputs,
    })
}

fn vst3_key(class_id: &str) -> Result<PluginKey, NotAPlugin> {
    let text = format!("vst3:{class_id}");
    let key = PluginKey::parse(&text).map_err(NotAPlugin::BadKey)?;
    match &key {
        PluginKey::Vst3 { class_id } => {
            if class_id.iter().all(|&b| b == 0) {
                Err(NotAPlugin::BadKey("the class id is all zeros".to_owned()))
            } else {
                Ok(key)
            }
        }
        PluginKey::Au { .. } => Err(NotAPlugin::BadKey(
            "the class id did not parse as a VST3 key".to_owned(),
        )),
    }
}

// ---------------------------------------------------------------------------
// Audio Unit
// ---------------------------------------------------------------------------

const fn four_cc(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

const AUFX: u32 = four_cc(b"aufx");
const AUMF: u32 = four_cc(b"aumf");
const AUMU: u32 = four_cc(b"aumu");
const AUGN: u32 = four_cc(b"augn");
const AUMI: u32 = four_cc(b"aumi");
const AUMX: u32 = four_cc(b"aumx");
const AUPN: u32 = four_cc(b"aupn");
const AUFC: u32 = four_cc(b"aufc");
const AUOU: u32 = four_cc(b"auou");

fn au_facts(c: &AuClass) -> Result<ClassFacts, NotAPlugin> {
    // 1. Refusal.
    if let Some(reason) = &c.refused {
        return Err(NotAPlugin::Refused(reason.clone()));
    }

    // 2. Key.
    let text = format!("au:{}", c.au_codes);
    let key = PluginKey::parse(&text).map_err(NotAPlugin::BadKey)?;
    let codes = match &key {
        PluginKey::Au { codes } => *codes,
        PluginKey::Vst3 { .. } => {
            return Err(NotAPlugin::BadKey(
                "the codes did not parse as an Audio Unit key".to_owned(),
            ));
        }
    };
    au_code_bytes(codes).map_err(NotAPlugin::BadKey)?;
    let [type_code, _subtype, manufacturer] = codes;

    // 3. Name and vendor.
    let (vendor, name) = match c.component_name.split_once(':') {
        Some((before, after)) => (clean(before), clean(after)),
        None => (String::new(), clean(&c.component_name)),
    };
    if name.is_empty() {
        return Err(NotAPlugin::NoName);
    }
    let vendor = if vendor.is_empty() {
        code_text(manufacturer)
    } else {
        vendor
    };

    // 4. Version.
    let version = match c.au_version {
        Some(v) => format!("{}.{}.{}", v >> 16, (v >> 8) & 0xFF, v & 0xFF),
        None => String::new(),
    };

    // 5. Category.
    let category = match type_code {
        AUFX => "Effect".to_owned(),
        AUMF => "Music Effect".to_owned(),
        AUMU => "Instrument".to_owned(),
        AUGN => "Generator".to_owned(),
        AUMI => "MIDI Processor".to_owned(),
        AUMX => "Mixer".to_owned(),
        AUPN => "Panner".to_owned(),
        AUFC => "Format Converter".to_owned(),
        AUOU => "Output".to_owned(),
        other => code_text(other),
    };

    // 6. Instrument.
    let is_instrument = type_code == AUMU;

    // 7. Channels.
    Ok(ClassFacts {
        key,
        path: c.path.clone(),
        name,
        vendor,
        version,
        category,
        is_instrument,
        inputs: c.inputs,
        outputs: c.outputs,
    })
}

/// A four-character code as text, high byte first. The codes have passed
/// `au_code_bytes`, so each byte is printable ASCII.
fn code_text(code: u32) -> String {
    code.to_be_bytes().iter().map(|&b| b as char).collect()
}
