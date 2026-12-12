//! Resolve Compose volume declarations into the mounts passed to each service.

use crate::{CliError, volumes};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Volume {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) name: Option<String>,
    external: bool,
}

fn storage_name(project: &str, key: &str, volume: Option<&Volume>) -> String {
    match volume {
        Some(Volume {
            name: Some(name), ..
        }) => name.clone(),
        Some(Volume { external: true, .. }) => key.to_owned(),
        _ => format!("{project}_{key}"),
    }
}

pub(super) fn validate(
    project: &str,
    declarations: &BTreeMap<String, Option<Volume>>,
) -> Result<(), CliError> {
    for (key, volume) in declarations {
        volumes::validate_name(key)?;
        let name = storage_name(project, key, volume.as_ref());
        volumes::validate_name(&name)?;
        if volume.as_ref().is_some_and(|volume| volume.external) && !volumes::named(&name)?.is_dir()
        {
            return Err(CliError::input(format!(
                "external volume {name:?} does not exist"
            )));
        }
    }
    Ok(())
}

pub(super) fn mounts(
    project: &str,
    declarations: &BTreeMap<String, Option<Volume>>,
    mounts: &[String],
) -> Result<(Vec<String>, volumes::Rules), CliError> {
    let mut rules = volumes::Rules::new();
    let mut targets = BTreeSet::new();
    let resolved = mounts
        .iter()
        .map(|mount| {
            let (source, target) = volumes::split_mount(mount)?;
            if !targets.insert(target) {
                return Err(CliError::usage(format!("duplicate volume target {target}")));
            }
            Ok(match declarations.get(source) {
                Some(volume) => {
                    let rule = if volume.as_ref().is_some_and(|v| v.external) {
                        volumes::Rule::External
                    } else {
                        volumes::Rule::Managed
                    };
                    rules.insert(target.to_owned(), rule);
                    format!(
                        "{}:{target}",
                        storage_name(project, source, volume.as_ref())
                    )
                }
                None => mount.clone(),
            })
        })
        .collect::<Result<_, CliError>>()?;
    Ok((resolved, rules))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_sources_use_the_project_or_an_explicit_storage_name() {
        let declarations = yaml_serde::from_str(
            "data:\nlogs: {}\nfixed: {name: shared}\npublic: {external: true}\nexisting: {external: true, name: imported}",
        ).unwrap();
        let args = [
            "data:/data",
            "logs:/log",
            "fixed:/shared",
            "public:/pub",
            "existing:/x",
            "legacy:/old",
            "./data:/host",
            r"D:\data:/drive",
        ]
        .map(str::to_owned);
        assert_eq!(
            mounts("first", &declarations, &args).unwrap().0,
            [
                "first_data:/data",
                "first_logs:/log",
                "shared:/shared",
                "public:/pub",
                "imported:/x",
                "legacy:/old",
                "./data:/host",
                r"D:\data:/drive"
            ]
        );
        assert_eq!(
            mounts("second", &declarations, &args[..1]).unwrap().0,
            ["second_data:/data"]
        );
    }

    #[test]
    fn malformed_volumes_are_rejected_during_preparation() {
        for text in ["'../escape': {}", "data: {name: '../escape'}"] {
            let declarations = yaml_serde::from_str(text).unwrap();
            assert!(validate("site", &declarations).is_err());
        }
        assert!(yaml_serde::from_str::<Volume>("driver: unknown").is_err());
        let declarations = BTreeMap::new();
        for invalid in [
            "./host",
            "cache:/",
            "cache://",
            "cache:/a/../b",
            "cache:/data:ro",
            ":/guest",
        ] {
            assert!(
                mounts("site", &declarations, &[invalid.into()]).is_err(),
                "{invalid}"
            );
        }
        assert!(
            mounts(
                "site",
                &declarations,
                &["./one:/data".into(), "./two:/data/".into()]
            )
            .is_err()
        );
    }
}
