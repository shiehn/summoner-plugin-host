use super::{Arc, Described, Plugin, PluginRef};

pub(super) fn describe(r: &PluginRef) -> Option<Described> {
    if let Some(d) = summoner_format_au::desc::of_ref(r) {
        return Some(Described {
            name: d.name.clone(),
            test_double: false,
            make: Box::new(move |c| {
                summoner_format_au::load(&d, c.ch_in, c.ch_out)
                    .map(|p| Arc::new(p) as Arc<dyn Plugin>)
                    .map_err(String::from)
            }),
        });
    }
    None
}
