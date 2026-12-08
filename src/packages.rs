use std::collections::BTreeMap;

use crate::build::{Declaration, SourceLocation};

#[derive(Default)]
pub(crate) struct Declarations<'a> {
    pub official: BTreeMap<&'a str, &'a SourceLocation>,
    pub aur: BTreeMap<&'a str, &'a SourceLocation>,
}

impl<'a> Declarations<'a> {
    pub fn read<C>(declarations: &'a [Declaration<C>]) -> Result<Self, String> {
        let mut result = Self::default();
        for declaration in declarations {
            let names = match declaration.kind.as_str() {
                "packages" => &mut result.official,
                "aur_packages" => &mut result.aur,
                _ => continue,
            };
            for argument in &declaration.arguments {
                let name = argument.as_str().filter(|name| valid_name(name));
                let Some(name) = name else {
                    return Err(format!(
                        "invalid package name {argument} in {} at {}:{}",
                        declaration.kind, declaration.source.path, declaration.source.line,
                    ));
                };
                names.entry(name).or_insert(&declaration.source);
            }
        }
        if let Some((name, official, aur)) = result
            .official
            .iter()
            .find_map(|(name, official)| result.aur.get(name).map(|aur| (name, official, aur)))
        {
            return Err(format!(
                "package {name:?} is declared in packages ({}:{}) and aur_packages ({}:{})",
                official.path, official.line, aur.path, aur.line,
            ));
        }
        Ok(result)
    }

    pub fn is_empty(&self) -> bool {
        self.official.is_empty() && self.aur.is_empty()
    }
}

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '.'])
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'@' | b'.' | b'_' | b'+' | b'-')
        })
}

pub(crate) fn has_packages<C>(declarations: &[Declaration<C>]) -> bool {
    declarations.iter().any(|declaration| {
        matches!(declaration.kind.as_str(), "packages" | "aur_packages")
            && !declaration.arguments.is_empty()
    })
}
