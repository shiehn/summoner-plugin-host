//! `summoner-web`: Web plugin host model for Signals & Sorcery Studio and Grimoire.
//!
//! Solves third-party and built-in plugin hosting in browser environments:
//! 1. **`FamiliarWasm`:** Portable Rust/C++ DSP modules (`familiar-wasm-abi`) instantiated inside the `AudioWorklet`.
//! 2. **`Wam2`:** Open-standard Web Audio Modules 2.0 (`descriptor.json` + ESM `WamNode`/`WamProcessor`).
//! 3. **`CompanionBridge`:** Optional authenticated `localhost` link to a native `grimoire-daemon` / `summoner-host`
//!    for rendering local VST3/AU plugins when Web Studio runs on a desktop OS, with graceful fallback when absent.
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![deny(clippy::print_stderr, clippy::print_stdout)]

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// Category of a web audio plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WebPluginKind {
    /// Software instrument (synth/sampler).
    Instrument,
    /// Audio effect.
    Effect,
}

/// Parsed WAM 2.0 `descriptor.json` metadata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Wam2Descriptor {
    /// Plugin display name.
    pub name: String,
    /// Vendor / author.
    pub vendor: String,
    /// Semantic version string.
    pub version: String,
    /// WAM SDK version (e.g. `"2.0.0"`).
    #[serde(default)]
    pub sdk_version: String,
    /// Whether the plugin accepts audio input.
    #[serde(default)]
    pub has_audio_input: bool,
    /// Whether the plugin produces audio output.
    #[serde(default = "default_true")]
    pub has_audio_output: bool,
    /// Whether the plugin accepts MIDI / event input.
    #[serde(default)]
    pub has_midi_input: bool,
    /// Whether the plugin is an instrument (synth/sampler).
    #[serde(default)]
    pub is_instrument: bool,
}

fn default_true() -> bool {
    true
}

impl Wam2Descriptor {
    /// Maps WAM2 capabilities to [`WebPluginKind`].
    pub fn plugin_kind(&self) -> WebPluginKind {
        if self.is_instrument {
            WebPluginKind::Instrument
        } else {
            WebPluginKind::Effect
        }
    }
}

/// How a plugin is hosted in Web Studio / Web Grimoire.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
#[non_exhaustive]
pub enum WebPluginSource {
    /// Portable `Familiar` WASM DSP module.
    FamiliarWasm {
        /// Module identifier or URL.
        module_uri: String,
    },
    /// Web Audio Modules 2.0 plugin.
    Wam2 {
        /// Base URL of the WAM2 bundle (`index.js` + `descriptor.json`).
        bundle_url: String,
        /// Parsed descriptor.
        descriptor: Wam2Descriptor,
    },
    /// Native VST3/AU plugin routed to a local desktop Companion Bridge.
    CompanionNative {
        /// Original desktop plugin ID (e.g. `"vst3:surge-xt"`).
        native_id: String,
        /// Optional portable fallback ID (`FamiliarWasm` or `Wam2`) when no bridge is connected.
        fallback_id: Option<String>,
    },
}

/// Result of resolving a plugin load on Web Studio.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LoadResolution {
    /// Load `FamiliarWasm` directly into the `AudioWorklet`.
    InWorkletWasm {
        /// Module URI.
        module_uri: String,
    },
    /// Dynamically import and instantiate a WAM 2.0 bundle in the browser.
    InBrowserWam2 {
        /// Bundle URL.
        bundle_url: String,
        /// Plugin kind.
        kind: WebPluginKind,
    },
    /// Route audio/MIDI to the connected local desktop Companion Bridge.
    ViaCompanionBridge {
        /// Native plugin ID on the desktop host.
        native_id: String,
    },
    /// Unavailable on this browser session (returns actionable `S-1027` unsupported error; graph continues).
    Unavailable {
        /// Human-readable reason.
        reason: String,
        /// Suggested portable replacement if registered.
        fallback_id: Option<String>,
    },
}

/// Errors from parsing WAM2 descriptors or registering plugins.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum WebHostError {
    /// Invalid WAM2 `descriptor.json`.
    InvalidDescriptor(String),
    /// Unknown plugin ID.
    UnknownPlugin(String),
}

impl fmt::Display for WebHostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WebHostError::InvalidDescriptor(msg) => write!(f, "invalid WAM2 descriptor: {msg}"),
            WebHostError::UnknownPlugin(id) => write!(f, "unknown web plugin: {id}"),
        }
    }
}

impl std::error::Error for WebHostError {}

/// Registry and load resolver for Web Studio / Web Grimoire plugins.
#[derive(Default)]
pub struct WebPluginHost {
    companion_connected: bool,
    plugins: BTreeMap<String, WebPluginSource>,
}

impl WebPluginHost {
    /// Creates a new `WebPluginHost`.
    pub fn new(companion_connected: bool) -> Self {
        Self {
            companion_connected,
            plugins: BTreeMap::new(),
        }
    }

    /// Sets whether a local desktop Companion Bridge (`grimoire-daemon` / `summoner-host`) is connected.
    pub fn set_companion_connected(&mut self, connected: bool) {
        self.companion_connected = connected;
    }

    /// Registers a plugin source under `id`.
    pub fn register(&mut self, id: impl Into<String>, source: WebPluginSource) {
        self.plugins.insert(id.into(), source);
    }

    /// Parses and registers a WAM 2.0 plugin from its `descriptor.json` payload.
    pub fn register_wam2_json(
        &mut self,
        id: impl Into<String>,
        bundle_url: impl Into<String>,
        descriptor_json: &str,
    ) -> Result<(), WebHostError> {
        let descriptor: Wam2Descriptor = serde_json::from_str(descriptor_json)
            .map_err(|e| WebHostError::InvalidDescriptor(e.to_string()))?;
        if descriptor.name.trim().is_empty() {
            return Err(WebHostError::InvalidDescriptor("empty plugin name".into()));
        }
        self.register(
            id,
            WebPluginSource::Wam2 {
                bundle_url: bundle_url.into(),
                descriptor,
            },
        );
        Ok(())
    }

    /// Resolves how `id` should be instantiated in the current browser session.
    pub fn resolve_load(&self, id: &str) -> Result<LoadResolution, WebHostError> {
        let src = self
            .plugins
            .get(id)
            .ok_or_else(|| WebHostError::UnknownPlugin(id.to_string()))?;
        Ok(match src {
            WebPluginSource::FamiliarWasm { module_uri } => LoadResolution::InWorkletWasm {
                module_uri: module_uri.clone(),
            },
            WebPluginSource::Wam2 {
                bundle_url,
                descriptor,
            } => LoadResolution::InBrowserWam2 {
                bundle_url: bundle_url.clone(),
                kind: descriptor.plugin_kind(),
            },
            WebPluginSource::CompanionNative {
                native_id,
                fallback_id,
            } => {
                if self.companion_connected {
                    LoadResolution::ViaCompanionBridge {
                        native_id: native_id.clone(),
                    }
                } else {
                    LoadResolution::Unavailable {
                        reason: format!(
                            "native plugin '{native_id}' requires desktop Companion Bridge"
                        ),
                        fallback_id: fallback_id.clone(),
                    }
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_wam2_familiar_and_companion_fallback() {
        let mut host = WebPluginHost::new(false);
        host.register(
            "surge-xt-wasm",
            WebPluginSource::FamiliarWasm {
                module_uri: "/wasm/surge_xt.wasm".into(),
            },
        );
        host.register_wam2_json(
            "dexed-wam2",
            "https://wam.example/dexed/",
            r#"{"name":"Dexed","vendor":"WAM","version":"1.0.0","isInstrument":true,"hasMidiInput":true}"#,
        )
        .unwrap();
        host.register(
            "vst3:surge-xt",
            WebPluginSource::CompanionNative {
                native_id: "vst3:surge-xt".into(),
                fallback_id: Some("surge-xt-wasm".into()),
            },
        );

        assert!(matches!(
            host.resolve_load("dexed-wam2").unwrap(),
            LoadResolution::InBrowserWam2 {
                kind: WebPluginKind::Instrument,
                ..
            }
        ));

        // Without companion bridge -> actionable Unavailable + fallback suggestion
        assert!(matches!(
            host.resolve_load("vst3:surge-xt").unwrap(),
            LoadResolution::Unavailable {
                fallback_id: Some(ref f),
                ..
            } if f == "surge-xt-wasm"
        ));

        // With companion bridge connected -> routes to local desktop Summoner
        host.set_companion_connected(true);
        assert!(matches!(
            host.resolve_load("vst3:surge-xt").unwrap(),
            LoadResolution::ViaCompanionBridge { .. }
        ));
    }

    #[test]
    fn enforces_panel_manifest_and_familiar_abi_v1_dispatch() {
        use familiar_panel_auth::{AuthorityError, PanelCapabilities};
        use familiar_wasm_abi::{
            AbiError, FAMILIAR_ABI_V1, FamiliarProcessor, GainProcessor, validate_and_process,
        };

        // 1. Panel authority enforcement remains separate from DSP ABI
        let caps = PanelCapabilities {
            methods: &["track.list", "param.set"],
            events: &["event.transport"],
        };
        assert!(caps.check_method("param.set").is_ok());
        assert_eq!(
            caps.check_method("project.export"),
            Err(AuthorityError::MethodDenied("project.export"))
        );
        assert_eq!(
            caps.check_event("event.fs"),
            Err(AuthorityError::EventDenied("event.fs"))
        );

        // 2. FamiliarWasm processor dispatch with ABI version guard
        let mut host = WebPluginHost::default();
        host.register(
            "familiar:gain",
            WebPluginSource::FamiliarWasm {
                module_uri: "/wasm/gain.wasm".into(),
            },
        );
        assert!(matches!(
            host.resolve_load("familiar:gain").unwrap(),
            LoadResolution::InWorkletWasm { .. }
        ));

        let mut proc = GainProcessor::default();
        proc.prepare(48_000, 128);
        proc.set_param(0, 0.5);
        let in_l = [1.0f32; 4];
        let in_r = [-0.5f32; 4];
        let mut out_l = [0.0f32; 4];
        let mut out_r = [0.0f32; 4];

        // Mismatched host ABI refused before touching outputs
        assert_eq!(
            validate_and_process(
                &mut proc,
                0x4641_4D99,
                &[&in_l, &in_r],
                &mut [&mut out_l, &mut out_r],
                4
            ),
            Err(AbiError::UnsupportedAbiVersion {
                found: FAMILIAR_ABI_V1,
                expected: 0x4641_4D99
            })
        );
        assert_eq!(out_l, [0.0; 4]);

        validate_and_process(
            &mut proc,
            FAMILIAR_ABI_V1,
            &[&in_l, &in_r],
            &mut [&mut out_l, &mut out_r],
            4,
        )
        .unwrap();
        assert_eq!(out_l, [0.5; 4]);
        assert_eq!(out_r, [-0.25; 4]);
    }
}
