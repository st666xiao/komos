use crate::SourceError;
use crate::host::rr::source::host_html::Field;
use scraper::{ElementRef, Html, Selector};
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;

// Atomic tendrils make Html Send. Its selector caches still need exclusive access.
pub type Document = Arc<Mutex<Html>>;
pub(crate) const MAX_DOCUMENT_SIZE: usize = 2 * 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
// Empty fields still occupy slots in the host and in the component ABI.
const MAX_OUTPUT_SLOTS: usize = 8 * 1024 * 1024 / size_of::<Option<String>>();

pub(crate) async fn run<T: Send + 'static>(
    gate: Arc<Semaphore>,
    task: impl FnOnce() -> Result<T, SourceError> + Send + 'static,
) -> Result<T, SourceError> {
    let permit = gate
        .acquire_owned()
        .await
        .map_err(|_| SourceError::Other("HTML work queue closed".into()))?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        task()
    })
    .await
    .map_err(|_| SourceError::Parse("HTML task failed".into()))?
}

pub(crate) async fn select<T: Send + 'static>(
    gate: Arc<Semaphore>,
    doc: Document,
    task: impl FnOnce(&Html) -> Result<T, SourceError> + Send + 'static,
) -> Result<T, SourceError> {
    run(gate, move || {
        let doc = doc
            .lock()
            .map_err(|_| SourceError::Other("HTML document unavailable".into()))?;
        task(&doc)
    })
    .await
}

pub(crate) fn texts(doc: &Html, css: &str) -> Result<Vec<String>, SourceError> {
    let selector = selector(css)?;
    let mut budget = Budget::new();
    doc.select(&selector)
        .map(|element| {
            budget.slot()?;
            text(element, &mut budget)
        })
        .collect()
}

pub(crate) fn attrs(doc: &Html, css: &str, name: &str) -> Result<Vec<String>, SourceError> {
    let selector = selector(css)?;
    let mut budget = Budget::new();
    doc.select(&selector)
        .filter_map(|element| element.attr(name))
        .map(|value| {
            budget.slot()?;
            budget.add(value.len())?;
            Ok(value.to_owned())
        })
        .collect()
}

pub(crate) fn rows(
    doc: &Html,
    css: &str,
    fields: &[Field],
) -> Result<Vec<Vec<Option<String>>>, SourceError> {
    let rows = selector(css)?;
    let choices = fields
        .iter()
        .map(|field| {
            let css = (!field.css.is_empty())
                .then(|| selector(&field.css))
                .transpose()?;
            Ok((css, field.attr.as_deref()))
        })
        .collect::<Result<Vec<_>, SourceError>>()?;
    let mut budget = Budget::new();
    doc.select(&rows)
        .map(|row| {
            budget.slot()?;
            choices
                .iter()
                .map(|(css, attr)| {
                    budget.slot()?;
                    let selected = match css {
                        Some(css) => row.select(css).next(),
                        None => Some(row),
                    };
                    let Some(element) = selected else {
                        return Ok(None);
                    };
                    match attr {
                        None => text(element, &mut budget).map(Some),
                        Some(name) => element
                            .attr(name)
                            .map(|value| {
                                budget.add(value.len())?;
                                Ok(value.to_owned())
                            })
                            .transpose(),
                    }
                })
                .collect()
        })
        .collect()
}

fn selector(css: &str) -> Result<Selector, SourceError> {
    // The selector parser recursively descends into functions.
    if css.len() > 4096 || css.bytes().filter(|byte| *byte == b'(').count() > 64 {
        return Err(SourceError::Limit(
            "CSS selector complexity limit exceeded".into(),
        ));
    }
    Selector::parse(css).map_err(|_| SourceError::Parse("invalid CSS selector".into()))
}

fn text(element: ElementRef<'_>, budget: &mut Budget) -> Result<String, SourceError> {
    let mut text = String::new();
    for part in element.text() {
        budget.add(part.len())?;
        text.push_str(part);
    }
    Ok(text)
}

struct Budget {
    bytes: usize,
    slots: usize,
}

impl Budget {
    fn new() -> Self {
        Self {
            bytes: MAX_OUTPUT_BYTES,
            slots: MAX_OUTPUT_SLOTS,
        }
    }

    fn slot(&mut self) -> Result<(), SourceError> {
        self.slots = self.slots.checked_sub(1).ok_or_else(output_limit)?;
        Ok(())
    }

    fn add(&mut self, bytes: usize) -> Result<(), SourceError> {
        self.bytes = self.bytes.checked_sub(bytes).ok_or_else(output_limit)?;
        Ok(())
    }
}

fn output_limit() -> SourceError {
    SourceError::Limit("HTML result limit exceeded".into())
}
