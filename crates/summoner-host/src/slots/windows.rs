use super::{Described, PluginRef};

pub(super) fn describe(r: &PluginRef) -> Option<Described> {
    r.au_codes()?;
    Some(Described {
        name: r.name().to_owned(),
        test_double: false,
        make: Box::new(|_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "Audio Unit v2 hosting is unavailable on Windows",
            )
            .to_string())
        }),
    })
}
