use pyo3::{
    exceptions::{PyRuntimeError, PyValueError},
    prelude::*,
};
use std::sync::Mutex;
use tokencat_core::{
    model::{CoreConfig, Query},
    pricing::{PricingCatalog, LITELLM_SOURCE},
    Engine,
};

/// Each Python client owns its engine; all access is serialized without holding the GIL.
#[pyclass(name = "Engine", module = "tokencat._native")]
struct PythonEngine {
    engine: Mutex<Option<Engine>>,
}

impl PythonEngine {
    fn with_engine<T>(&self, action: impl FnOnce(&mut Engine) -> Result<T, String>) -> PyResult<T> {
        let mut guard = self
            .engine
            .lock()
            .map_err(|_| PyRuntimeError::new_err("Native engine lock is poisoned"))?;
        let engine = guard
            .as_mut()
            .ok_or_else(|| PyRuntimeError::new_err("Native engine is closed"))?;
        action(engine).map_err(PyRuntimeError::new_err)
    }
}

#[pymethods]
impl PythonEngine {
    #[new]
    fn new(py: Python<'_>, config_json: &str) -> PyResult<Self> {
        let config: CoreConfig = serde_json::from_str(config_json)
            .map_err(|error| PyValueError::new_err(error.to_string()))?;
        let engine = py
            .detach(|| Engine::open(config))
            .map_err(PyRuntimeError::new_err)?;
        Ok(Self {
            engine: Mutex::new(Some(engine)),
        })
    }

    #[pyo3(signature = (hermes_rows = None))]
    fn scan(&self, py: Python<'_>, hermes_rows: Option<&str>) -> PyResult<String> {
        py.detach(|| {
            self.with_engine(|engine| {
                serde_json::to_string(&engine.scan_with_hermes(hermes_rows)?)
                    .map_err(|error| error.to_string())
            })
        })
    }

    fn query(&self, py: Python<'_>, query_json: &str) -> PyResult<String> {
        let query: Query = serde_json::from_str(query_json)
            .map_err(|error| PyValueError::new_err(error.to_string()))?;
        py.detach(|| {
            self.with_engine(|engine| {
                serde_json::to_string(&engine.query(&query)?).map_err(|error| error.to_string())
            })
        })
    }

    fn close(&self, py: Python<'_>) -> PyResult<()> {
        py.detach(|| {
            self.engine
                .lock()
                .map_err(|_| PyRuntimeError::new_err("Native engine lock is poisoned"))?
                .take();
            Ok(())
        })
    }
}

/// Check a downloaded catalog without opening a usage ledger or scanning providers.
#[pyfunction]
fn validate_catalog(py: Python<'_>, content: &str, retrieved_at: &str) -> PyResult<usize> {
    py.detach(|| {
        PricingCatalog::from_json(content, retrieved_at)
            .map(|catalog| catalog.models.len())
            .map_err(PyValueError::new_err)
    })
}

#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add("HERMES_USAGE_SQL", tokencat_core::hermes::USAGE_SQL)?;
    module.add("LITELLM_SOURCE", LITELLM_SOURCE)?;
    module.add_function(wrap_pyfunction!(validate_catalog, module)?)?;
    module.add_class::<PythonEngine>()?;
    Ok(())
}
