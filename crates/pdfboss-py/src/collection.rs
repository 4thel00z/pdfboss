//! The catalog's portable collection and its named pages as Python sees
//! them. Name tree keys are bytes, dates ISO 8601 strings, enumerations
//! kebab-case strings and object references `(num, gen)` tuples.

use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict};
use pyo3::IntoPyObjectExt;

use pdfboss_core::{
    Collection as CoreCollection, CollectionField as CoreField, CollectionSubitem as CoreSubitem,
    CollectionValue, CollectionView, NamedPage as CoreNamedPage, NamedPageKind,
};

use crate::{ref_tuple, repr_bool, repr_opt, repr_opt_str, repr_str};

fn view_str(view: CollectionView) -> &'static str {
    match view {
        CollectionView::Details => "details",
        CollectionView::Tiles => "tiles",
        CollectionView::Hidden => "hidden",
    }
}

/// How the catalog presents the embedded files: the columns, the sort
/// order, the file shown first and the values each file carries.
#[pyclass(frozen)]
pub(crate) struct Collection {
    inner: CoreCollection,
}

impl From<CoreCollection> for Collection {
    fn from(inner: CoreCollection) -> Collection {
        Collection { inner }
    }
}

#[pymethods]
impl Collection {
    /// The initial view: `"details"`, `"tiles"` or `"hidden"`.
    #[getter]
    fn view(&self) -> &'static str {
        view_str(self.inner.view)
    }

    /// The name tree key of the file shown first; `None` for the
    /// containing document.
    #[getter]
    fn initial_file<'py>(&self, py: Python<'py>) -> Option<Bound<'py, PyBytes>> {
        let key = self.inner.initial_file.as_deref()?;
        Some(PyBytes::new(py, key))
    }

    /// The columns by field key.
    #[getter]
    fn schema<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let schema = PyDict::new(py);
        for (key, field) in &self.inner.schema {
            schema.set_item(
                key,
                CollectionField {
                    inner: field.clone(),
                }
                .into_pyobject(py)?,
            )?;
        }
        Ok(schema)
    }

    /// The sort keys in priority order, as `(field, ascending)` pairs.
    #[getter]
    fn sort(&self) -> Vec<(&str, bool)> {
        self.inner
            .sort
            .iter()
            .map(|key| (key.field.as_str(), key.ascending))
            .collect()
    }

    /// The values each file carries, by name tree key and field key. A
    /// file without any is left out; `Document.embedded_files` lists all.
    #[getter]
    fn items<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let items = PyDict::new(py);
        for (key, item) in &self.inner.items {
            let values = PyDict::new(py);
            for (field, subitem) in item {
                values.set_item(
                    field,
                    CollectionSubitem {
                        inner: subitem.clone(),
                    }
                    .into_pyobject(py)?,
                )?;
            }
            items.set_item(PyBytes::new(py, key), values)?;
        }
        Ok(items)
    }

    fn __repr__(&self) -> String {
        format!(
            "Collection(view={}, schema={}, items={})",
            repr_str(self.view()),
            self.inner.schema.len(),
            self.inner.items.len()
        )
    }
}

/// One column of a collection.
#[pyclass(frozen)]
pub(crate) struct CollectionField {
    inner: CoreField,
}

#[pymethods]
impl CollectionField {
    /// What the column shows, as written: `"S"`, `"D"` or `"N"` for a
    /// text, date or number of the file's item, `"F"`, `"Desc"`,
    /// `"ModDate"`, `"CreationDate"` or `"Size"` for the file's own data.
    #[getter]
    fn subtype(&self) -> &str {
        &self.inner.subtype
    }

    /// The column title.
    #[getter]
    fn name(&self) -> &str {
        &self.inner.name
    }

    /// The column's relative position.
    #[getter]
    fn order(&self) -> Option<i64> {
        self.inner.order
    }

    /// Whether the column is shown at first.
    #[getter]
    fn visible(&self) -> bool {
        self.inner.visible
    }

    /// Whether a viewer may offer to edit the values.
    #[getter]
    fn editable(&self) -> bool {
        self.inner.editable
    }

    fn __repr__(&self) -> String {
        format!(
            "CollectionField(name={}, subtype={}, visible={})",
            repr_str(&self.inner.name),
            repr_str(&self.inner.subtype),
            repr_bool(self.inner.visible)
        )
    }
}

/// One value a file carries for a collection column.
#[pyclass(frozen)]
pub(crate) struct CollectionSubitem {
    inner: CoreSubitem,
}

#[pymethods]
impl CollectionSubitem {
    /// A str, an int, a float, or a date as an ISO 8601 string; `None`
    /// when only a prefix is given.
    #[getter]
    fn value<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyAny>>> {
        let Some(value) = &self.inner.value else {
            return Ok(None);
        };
        match value {
            CollectionValue::Text(text) => text.into_bound_py_any(py),
            CollectionValue::Date(date) => date.to_iso8601().into_bound_py_any(py),
            CollectionValue::Integer(number) => number.into_bound_py_any(py),
            CollectionValue::Real(number) => number.into_bound_py_any(py),
        }
        .map(Some)
    }

    /// Text shown before the value and ignored when sorting.
    #[getter]
    fn prefix(&self) -> Option<&str> {
        self.inner.prefix.as_deref()
    }

    fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        let value = self.value(py)?.map(|v| v.repr()).transpose()?;
        Ok(format!(
            "CollectionSubitem(value={}, prefix={})",
            repr_opt(value),
            repr_opt_str(self.inner.prefix.as_deref())
        ))
    }
}

/// A page the catalog names for use in interactive forms.
#[pyclass(frozen)]
pub(crate) struct NamedPage {
    inner: CoreNamedPage,
}

impl From<CoreNamedPage> for NamedPage {
    fn from(inner: CoreNamedPage) -> NamedPage {
        NamedPage { inner }
    }
}

#[pymethods]
impl NamedPage {
    /// The name tree key, as stored.
    #[getter]
    fn name<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
        PyBytes::new(py, &self.inner.name)
    }

    /// The page or template dictionary's `(num, gen)` reference.
    #[getter]
    #[pyo3(name = "ref")]
    fn object_ref(&self) -> (u32, u16) {
        ref_tuple(self.inner.page)
    }

    /// `"visible"` for a page of the document, `"template"` for an
    /// invisible one outside the page tree.
    #[getter]
    fn kind(&self) -> &'static str {
        match self.inner.kind {
            NamedPageKind::Visible { .. } => "visible",
            NamedPageKind::Template => "template",
        }
    }

    /// The 0-based index of a visible page; `None` for a template.
    #[getter]
    fn page(&self) -> Option<usize> {
        match self.inner.kind {
            NamedPageKind::Visible { index } => Some(index),
            NamedPageKind::Template => None,
        }
    }

    fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        Ok(format!(
            "NamedPage(name={}, kind={}, page={})",
            self.name(py).repr()?,
            repr_str(self.kind()),
            repr_opt(self.page())
        ))
    }
}

pub(crate) fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<Collection>()?;
    module.add_class::<CollectionField>()?;
    module.add_class::<CollectionSubitem>()?;
    module.add_class::<NamedPage>()?;
    Ok(())
}
