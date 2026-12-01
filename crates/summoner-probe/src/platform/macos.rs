use crate::{Reason, macho, validate::mtime_ms};
use std::sync::Arc;
use summoner_proc::Plugin;
use summoner_proto::plugin::{AuClass, ScanClass};
use summoner_sys::bundle::Bundle;

pub(super) fn discover_au(b: &Bundle) -> Result<Vec<ScanClass>, String> {
    use summoner_sys::au::{SCOPE_INPUT, SCOPE_OUTPUT};
    let reg = summoner_sys::au::register(b).map_err(|e| format!("{e:?}"))?;
    let mut out = Vec::new();
    for (comp, full) in &reg.components {
        let base = {
            let mut msg = AuClass::default();
            msg.path = b.path().display().to_string();
            msg.bundle_mtime_ms = mtime_ms(b.path());
            msg.entry = comp.entry;
            msg.au_codes = summoner_format_au::desc::codes_string(&comp.desc);
            msg.component_name = full.clone();
            msg.au_version = None;
            msg.inputs = None;
            msg.outputs = None;
            msg.refused = None;
            msg
        };
        if let Err(why) =
            summoner_format_au::desc::check_codes(summoner_format_au::desc::codes_of(&comp.desc))
        {
            out.push(ScanClass::Au({
                let mut msg = base;
                msg.refused = Some(why.into());
                msg
            }));
            continue;
        }
        let name = summoner_format_au::desc::name_and_manufacturer(full).0;
        let inst = comp.instantiate().map_err(|e| format!("{name}: {e:?}"))?;
        let (ins, outs) = (
            inst.stream_channels(SCOPE_INPUT),
            inst.stream_channels(SCOPE_OUTPUT),
        );
        drop(inst);
        out.push(ScanClass::Au({
            let mut msg = base;
            msg.au_version = Some(comp.version);
            msg.inputs = Some(ins);
            msg.outputs = Some(outs);
            msg
        }));
    }
    Ok(out)
}

pub(super) fn check_arch(b: &Bundle) -> Result<(), (Reason, String)> {
    match macho::executable(b.path())
        .map_err(String::from)
        .and_then(|e| macho::arch_of(&e).map_err(|x| x.to_string()))
    {
        Ok(macho::Arch::Arm64) => Ok(()),
        Ok(macho::Arch::Other(types)) => {
            let names: Vec<String> = types.into_iter().map(macho::cpu_name).collect();
            Err((
                Reason::Arch,
                format!("{} only, no arm64 slice; nothing loaded", names.join(", ")),
            ))
        }
        Ok(macho::Arch::NotMachO) => Err((
            Reason::Arch,
            "not a Mach-O executable; nothing loaded".into(),
        )),
        Err(e) => Err((Reason::NotFound, format!("no executable: {e}"))),
    }
}

pub(super) fn load_au(
    name: &str,
    path: &str,
    codes: [u32; 3],
    ch_in: u32,
) -> Result<Arc<dyn Plugin>, String> {
    let description =
        summoner_format_au::desc::Description::new(name.to_owned(), path.to_owned(), codes);
    summoner_format_au::load(&description, ch_in, 2)
        .map(|plugin| Arc::new(plugin) as Arc<dyn Plugin>)
        .map_err(String::from)
}
