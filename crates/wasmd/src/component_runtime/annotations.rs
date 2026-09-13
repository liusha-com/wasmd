//! Annotation selection is metadata-only; all Linker bindings remain explicit.
use super::{
    Component, ComponentExecutionError, ComponentExecutionErrorKind, missing_world_external,
};
use wasmd_component_types::{ComponentExport, ComponentExternName, ComponentImport};

impl Component {
    /// Selects one top-level import by its exact, opaque external-id.
    ///
    /// This performs no I/O and grants no capability. Bind the returned name
    /// explicitly on a `ComponentLinker` after applying the host's own policy.
    /// Names and `implements` are not fallbacks; nested components are separate scopes.
    ///
    /// # Errors
    /// Returns a link error if the id is missing or occurs on multiple imports.
    pub fn select_import_by_external_id(
        &self,
        id: &str,
    ) -> Result<&ComponentImport, ComponentExecutionError> {
        let index = select_id(self.imports().iter().map(|item| &item.name), id, "import")?;
        Ok(&self.imports()[index])
    }

    /// Selects one top-level export by its exact, opaque external-id.
    ///
    /// Selection does not instantiate a component or invoke an export.
    ///
    /// # Errors
    /// Returns a link error if the id is missing or occurs on multiple exports.
    pub fn select_export_by_external_id(
        &self,
        id: &str,
    ) -> Result<&ComponentExport, ComponentExecutionError> {
        let index = select_id(self.exports().iter().map(|item| &item.name), id, "export")?;
        Ok(&self.exports()[index])
    }
}

fn select_id<'a>(
    names: impl Iterator<Item = &'a ComponentExternName>,
    id: &str,
    direction: &str,
) -> Result<usize, ComponentExecutionError> {
    let mut matches = names
        .enumerate()
        .filter(|(_, name)| name.external_id.as_deref() == Some(id));
    let (index, _) = matches
        .next()
        .ok_or_else(|| link_error(format!("no component {direction} has external-id `{id}`")))?;
    if matches.next().is_some() {
        return Err(link_error(format!(
            "ambiguous component {direction} external-id `{id}`"
        )));
    }
    Ok(index)
}

pub(super) fn select_world_external<'a>(
    names: impl Iterator<Item = &'a ComponentExternName>,
    expected: &str,
    direction: &str,
) -> Result<usize, ComponentExecutionError> {
    let mut exact = None;
    let mut implementation = None;
    let mut ambiguous = false;
    for (index, name) in names.enumerate() {
        if name.name == expected {
            exact = Some(index);
        }
        if name.implements.as_deref() == Some(expected) {
            ambiguous |= implementation.is_some();
            implementation = Some(index);
        }
    }
    // A named WIT world item is an explicit choice. Otherwise implements is
    // only a unique fallback; never let file/section order pick an instance.
    if let Some(index) = exact {
        return Ok(index);
    }
    if ambiguous {
        return Err(link_error(format!(
            "ambiguous WIT world {direction} `{expected}`; use distinct named world items"
        )));
    }
    implementation.ok_or_else(|| missing_world_external(direction, expected))
}

fn link_error(message: String) -> ComponentExecutionError {
    ComponentExecutionError::new(ComponentExecutionErrorKind::Link, message)
}
