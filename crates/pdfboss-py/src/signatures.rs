//! Signature references as Python sees them: which transform a signature
//! declares and its parameters. Nothing here verifies a signature or
//! enforces what it declares.

use pyo3::prelude::*;
use pyo3::IntoPyObjectExt;

use pdfboss_core::{
    FieldMdpAction, PermissionReferences as CorePermissionReferences,
    SignatureReference as CoreReference, TransformParams, UsageRights as CoreUsageRights,
};

use crate::{ref_tuple, repr_bool, repr_str};

fn action_str(action: FieldMdpAction) -> &'static str {
    match action {
        FieldMdpAction::All => "all",
        FieldMdpAction::Include => "include",
        FieldMdpAction::Exclude => "exclude",
    }
}

/// Every reference of `inner`, as Python objects.
pub(crate) fn signature_references(inner: Vec<CoreReference>) -> Vec<SignatureReference> {
    inner
        .into_iter()
        .map(|inner| SignatureReference { inner })
        .collect()
}

/// The signature references of the catalog's two permission handlers.
#[pyclass(frozen)]
pub(crate) struct PermissionReferences {
    inner: CorePermissionReferences,
}

impl From<CorePermissionReferences> for PermissionReferences {
    fn from(inner: CorePermissionReferences) -> PermissionReferences {
        PermissionReferences { inner }
    }
}

#[pymethods]
impl PermissionReferences {
    /// The certifying signature's references; empty without one.
    #[getter]
    fn doc_mdp(&self) -> Vec<SignatureReference> {
        signature_references(self.inner.doc_mdp.clone())
    }

    /// The usage rights signature's references; empty without one.
    #[getter]
    fn usage_rights(&self) -> Vec<SignatureReference> {
        signature_references(self.inner.usage_rights.clone())
    }

    fn __repr__(&self) -> String {
        format!(
            "PermissionReferences(doc_mdp={}, usage_rights={})",
            self.inner.doc_mdp.len(),
            self.inner.usage_rights.len()
        )
    }
}

/// One entry of a signature's `/Reference` array.
#[pyclass(frozen)]
pub(crate) struct SignatureReference {
    inner: CoreReference,
}

#[pymethods]
impl SignatureReference {
    /// The transform as written: `"DocMDP"`, `"UR"` (often written
    /// `"UR3"`), `"FieldMDP"` or a name the standard does not define.
    #[getter]
    fn transform_method(&self) -> &str {
        &self.inner.transform_method
    }

    /// The transform's parameters: a `DocMdpParams`, `UsageRights` or
    /// `FieldMdpParams`; `None` for another method or unreadable ones.
    #[getter]
    fn transform_params<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyAny>>> {
        let Some(params) = self.inner.transform_params.clone() else {
            return Ok(None);
        };
        match params {
            TransformParams::DocMdp {
                permission,
                version,
            } => DocMdpParams {
                permission,
                version,
            }
            .into_bound_py_any(py),
            TransformParams::UsageRights(inner) => UsageRights { inner }.into_bound_py_any(py),
            TransformParams::FieldMdp {
                action,
                fields,
                version,
            } => FieldMdpParams {
                action: action_str(action),
                fields,
                version,
            }
            .into_bound_py_any(py),
        }
        .map(Some)
    }

    /// The object the transform covers as a `(num, gen)` reference.
    #[getter]
    fn data(&self) -> Option<(u32, u16)> {
        self.inner.data.map(ref_tuple)
    }

    /// The digest algorithm named, `"MD5"` when absent.
    #[getter]
    fn digest_method(&self) -> &str {
        &self.inner.digest_method
    }

    fn __repr__(&self) -> String {
        format!(
            "SignatureReference(transform_method={}, digest_method={})",
            repr_str(&self.inner.transform_method),
            repr_str(&self.inner.digest_method)
        )
    }
}

/// The changes a certifying signature declares it allows.
#[pyclass(frozen)]
pub(crate) struct DocMdpParams {
    permission: u8,
    version: String,
}

#[pymethods]
impl DocMdpParams {
    /// 1 for no changes, 2 for filling forms and signing, 3 for
    /// annotating as well.
    #[getter]
    fn permission(&self) -> u8 {
        self.permission
    }

    /// The parameters' version, `"1.2"` when absent.
    #[getter]
    fn version(&self) -> &str {
        &self.version
    }

    fn __repr__(&self) -> String {
        format!("DocMdpParams(permission={})", self.permission)
    }
}

/// The form fields a signature declares it covers.
#[pyclass(frozen)]
pub(crate) struct FieldMdpParams {
    action: &'static str,
    fields: Vec<String>,
    version: String,
}

#[pymethods]
impl FieldMdpParams {
    /// `"all"` fields, only those listed (`"include"`), or all but those
    /// listed (`"exclude"`).
    #[getter]
    fn action(&self) -> &'static str {
        self.action
    }

    /// The field names listed.
    #[getter]
    fn fields(&self) -> Vec<String> {
        self.fields.clone()
    }

    /// The parameters' version, `"1.2"` when absent.
    #[getter]
    fn version(&self) -> &str {
        &self.version
    }

    fn __repr__(&self) -> String {
        format!(
            "FieldMdpParams(action={}, fields={})",
            repr_str(self.action),
            self.fields.len()
        )
    }
}

/// The rights a usage rights signature lists, as written.
#[pyclass(frozen)]
pub(crate) struct UsageRights {
    inner: CoreUsageRights,
}

#[pymethods]
impl UsageRights {
    /// The parameters' version, `"2.2"` when absent.
    #[getter]
    fn version(&self) -> &str {
        &self.inner.version
    }

    /// Whether permissions the signature does not grant are withheld.
    #[getter]
    fn restrict_permissions(&self) -> bool {
        self.inner.restrict_permissions
    }

    /// The message shown when the document is opened.
    #[getter]
    fn message(&self) -> Option<&str> {
        self.inner.message.as_deref()
    }

    #[getter]
    fn document(&self) -> Vec<String> {
        self.inner.document.clone()
    }

    #[getter]
    fn annotations(&self) -> Vec<String> {
        self.inner.annotations.clone()
    }

    #[getter]
    fn form(&self) -> Vec<String> {
        self.inner.form.clone()
    }

    #[getter]
    fn signature(&self) -> Vec<String> {
        self.inner.signature.clone()
    }

    #[getter]
    fn embedded_files(&self) -> Vec<String> {
        self.inner.embedded_files.clone()
    }

    fn __repr__(&self) -> String {
        format!(
            "UsageRights(version={}, restrict_permissions={})",
            repr_str(&self.inner.version),
            repr_bool(self.inner.restrict_permissions)
        )
    }
}

pub(crate) fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<PermissionReferences>()?;
    module.add_class::<SignatureReference>()?;
    module.add_class::<DocMdpParams>()?;
    module.add_class::<FieldMdpParams>()?;
    module.add_class::<UsageRights>()?;
    Ok(())
}
