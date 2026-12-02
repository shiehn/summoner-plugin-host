//! Real Linux VST3 bundle loading through the development fence.
#![cfg(all(target_os = "linux", feature = "vst3"))]

#[path = "../../../testkit/plugins/lab_plugins.rs"]
mod lab_plugins;

use summoner_sys::bundle::{Bundle, Format, allowed_root, process_images_clean};
use summoner_sys::vst3::{Error, Module};

static LOAD: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn the_gain_factory_loads_from_the_lab_bundle() {
    if lab_plugins::absent("the_gain_factory_loads_from_the_lab_bundle") {
        return;
    }
    let _load = LOAD.lock().unwrap();
    let path = allowed_root(Format::Vst3)
        .unwrap()
        .join("summoner-lab-gain.vst3");
    let bundle = Bundle::check_dev(&path, Format::Vst3).unwrap();
    let module = Module::open(&bundle).unwrap();
    assert!(
        module
            .classes()
            .iter()
            .any(|class| class.name == "Summoner Lab Gain")
    );
    process_images_clean().unwrap();
}

fn assert_lifecycle_refusal(fixture: &str, refusal: &str) {
    if lab_plugins::absent(fixture) {
        return;
    }
    let _load = LOAD.lock().unwrap();
    let path = allowed_root(Format::Vst3)
        .unwrap()
        .join(format!("summoner-lab-{fixture}.vst3"));
    let bundle = Bundle::check_dev(&path, Format::Vst3).unwrap();
    assert_eq!(
        Module::open(&bundle).err(),
        Some(Error::Failed(refusal.into()))
    );
    // The refused module stays mapped (RTLD_NODELETE, tests/linux_module_loader.rs): its code never unmaps under a
    // thread or destructor of its own; what matters is the refusal, with nothing of it running.
    assert!(
        summoner_sys::images::try_loaded()
            .unwrap()
            .iter()
            .any(|image| image.starts_with(&path)),
        "the refused module is still mapped (RTLD_NODELETE)"
    );
}

#[test]
fn a_missing_entry_point_is_refused_and_stays_mapped() {
    assert_lifecycle_refusal(
        "missing-entry",
        "the module lacks ModuleEntry, ModuleExit or GetPluginFactory",
    );
}

#[test]
fn a_failed_module_entry_is_refused_and_stays_mapped() {
    assert_lifecycle_refusal("entry-refused", "ModuleEntry failed");
}
