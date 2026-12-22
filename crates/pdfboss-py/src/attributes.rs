//! The typed attributes of a structure element as Python sees them: user
//! properties, printed form fields and table cells.

use pyo3::prelude::*;
use pyo3::types::PyBytes;

use pdfboss_core::{
    HeaderScope, PrintFieldAttributes as CorePrintField, PrintFieldRole, PrintFieldState,
    TableCellAttributes as CoreTableCell, UserProperty as CoreUserProperty,
};

use crate::{object_to_py, repr_bool, repr_opt_str, repr_str};

fn role_str(role: PrintFieldRole) -> &'static str {
    match role {
        PrintFieldRole::RadioButton => "radio-button",
        PrintFieldRole::CheckBox => "check-box",
        PrintFieldRole::PushButton => "push-button",
        PrintFieldRole::TextValue => "text-value",
    }
}

fn state_str(state: PrintFieldState) -> &'static str {
    match state {
        PrintFieldState::Off => "off",
        PrintFieldState::On => "on",
        PrintFieldState::Neutral => "neutral",
    }
}

fn scope_str(scope: HeaderScope) -> &'static str {
    match scope {
        HeaderScope::Row => "row",
        HeaderScope::Column => "column",
        HeaderScope::Both => "both",
    }
}

/// One user property of a structure element.
#[pyclass(frozen)]
pub(crate) struct UserProperty {
    inner: CoreUserProperty,
}

impl From<CoreUserProperty> for UserProperty {
    fn from(inner: CoreUserProperty) -> UserProperty {
        UserProperty { inner }
    }
}

#[pymethods]
impl UserProperty {
    #[getter]
    fn name(&self) -> &str {
        &self.inner.name
    }

    /// The value as plain Python data.
    #[getter]
    fn value<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        object_to_py(py, &self.inner.value)
    }

    /// The value formatted for display.
    #[getter]
    fn formatted(&self) -> Option<&str> {
        self.inner.formatted.as_deref()
    }

    /// Whether a viewer should leave the property out.
    #[getter]
    fn hidden(&self) -> bool {
        self.inner.hidden
    }

    fn __repr__(&self) -> String {
        format!(
            "UserProperty(name={}, hidden={})",
            repr_str(&self.inner.name),
            repr_bool(self.inner.hidden)
        )
    }
}

/// The attributes of a form field printed as page content.
#[pyclass(frozen)]
pub(crate) struct PrintField {
    inner: CorePrintField,
}

impl From<CorePrintField> for PrintField {
    fn from(inner: CorePrintField) -> PrintField {
        PrintField { inner }
    }
}

#[pymethods]
impl PrintField {
    /// `"radio-button"`, `"check-box"`, `"push-button"` or
    /// `"text-value"`; `None` when not given.
    #[getter]
    fn role(&self) -> Option<&'static str> {
        self.inner.role.map(role_str)
    }

    /// `"on"`, `"off"` or `"neutral"`; `"off"` when not given.
    #[getter]
    fn checked(&self) -> &'static str {
        state_str(self.inner.checked)
    }

    /// The field's alternate name.
    #[getter]
    fn description(&self) -> Option<&str> {
        self.inner.description.as_deref()
    }

    fn __repr__(&self) -> String {
        format!(
            "PrintField(role={}, checked={})",
            repr_opt_str(self.role()),
            repr_str(self.checked())
        )
    }
}

/// The table attributes of a header or data cell.
#[pyclass(frozen)]
pub(crate) struct TableCell {
    inner: CoreTableCell,
}

impl From<CoreTableCell> for TableCell {
    fn from(inner: CoreTableCell) -> TableCell {
        TableCell { inner }
    }
}

#[pymethods]
impl TableCell {
    #[getter]
    fn row_span(&self) -> u32 {
        self.inner.row_span
    }

    #[getter]
    fn col_span(&self) -> u32 {
        self.inner.col_span
    }

    /// The element identifiers of the cell's headers, as stored.
    #[getter]
    fn headers<'py>(&self, py: Python<'py>) -> Vec<Bound<'py, PyBytes>> {
        self.inner
            .headers
            .iter()
            .map(|id| PyBytes::new(py, id))
            .collect()
    }

    /// The cells a header cell applies to: `"row"`, `"column"` or
    /// `"both"`; `None` when not given and for a data cell.
    #[getter]
    fn scope(&self) -> Option<&'static str> {
        self.inner.scope.map(scope_str)
    }

    fn __repr__(&self) -> String {
        format!(
            "TableCell(row_span={}, col_span={}, scope={})",
            self.inner.row_span,
            self.inner.col_span,
            repr_opt_str(self.scope())
        )
    }
}

pub(crate) fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<UserProperty>()?;
    module.add_class::<PrintField>()?;
    module.add_class::<TableCell>()?;
    Ok(())
}
