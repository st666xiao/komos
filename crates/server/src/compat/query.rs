use super::{bad_request, catalog::List};
use crate::error::ApiError;
use komga_core::AppError;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Params(HashMap<String, Vec<String>>);

impl Params {
    pub(super) fn parse(raw: Option<String>) -> Self {
        let mut params = Self::default();
        for (key, value) in
            url::form_urlencoded::parse(raw.as_deref().unwrap_or_default().as_bytes())
        {
            params
                .0
                .entry(key.into_owned())
                .or_default()
                .push(value.into_owned());
        }
        params
    }

    pub(super) fn repeated(&self, key: &str) -> &[String] {
        self.0.get(key).map(Vec::as_slice).unwrap_or_default()
    }

    pub(super) fn values(&self, key: &str) -> Vec<&str> {
        // Spring splits a single string on commas. Repeated parameters arrive as an array.
        match self.repeated(key) {
            [] => Vec::new(),
            [only] if only.is_empty() => Vec::new(),
            [only] => only.split(',').map(str::trim).collect(),
            items => items.iter().map(String::as_str).collect(),
        }
    }

    pub(super) fn enum_values(&self, key: &str, allowed: &[&str]) -> Result<Vec<&str>, ApiError> {
        let values: Vec<_> = self.values(key).into_iter().map(str::trim).collect();
        if values
            .iter()
            .any(|value| !value.is_empty() && !allowed.contains(value))
        {
            return Err(bad_request("invalid enum parameter"));
        }
        // Spring binds an empty enum list entry to null before the controller
        // attempts to construct the corresponding search operator.
        if values.contains(&"") {
            return Err(AppError::Internal("empty enum list item".into()).into());
        }
        Ok(values)
    }

    pub(super) fn authors(&self) -> impl Iterator<Item = (&str, &str)> {
        self.repeated("author")
            .iter()
            .filter_map(|value| value.rsplit_once(','))
    }

    pub(super) fn sort_fields(&self) -> impl Iterator<Item = (&str, bool)> {
        self.repeated("sort").iter().flat_map(|value| {
            let mut fields: Vec<_> = value
                .split(',')
                .filter(|field| {
                    !field
                        .trim_matches(|c: char| c == '.' || c.is_whitespace())
                        .is_empty()
                })
                .collect();
            if fields
                .last()
                .is_some_and(|field| field.eq_ignore_ascii_case("ignorecase"))
            {
                fields.pop();
            }
            let descending = fields
                .last()
                .is_some_and(|field| field.eq_ignore_ascii_case("desc"));
            if descending
                || fields
                    .last()
                    .is_some_and(|field| field.eq_ignore_ascii_case("asc"))
            {
                fields.pop();
            }
            fields.into_iter().map(move |field| (field, descending))
        })
    }

    pub(super) fn boolean(&self, key: &str) -> Result<Option<bool>, ApiError> {
        match self
            .repeated(key)
            .first()
            .map(|v| v.trim().to_ascii_lowercase())
            .as_deref()
        {
            None => Ok(None),
            Some("") if key != "unpaged" => Ok(None),
            Some("true" | "on" | "yes" | "1") => Ok(Some(true)),
            Some("false" | "off" | "no" | "0") => Ok(Some(false)),
            _ => Err(bad_request("invalid boolean parameter")),
        }
    }

    pub(super) fn pageable(&self) -> List {
        let number = |key| {
            self.repeated(key)
                .first()
                .and_then(|v| v.parse::<i32>().ok())
        };
        List {
            page: number("page").unwrap_or(0).max(0) as u32,
            size: number("size")
                .filter(|&n| n > 0)
                .map(|n| n.min(2000) as u32),
            credits_as_read: self
                .repeated("credits_as_read")
                .first()
                .is_some_and(|value| value == "true"),
            ..List::default()
        }
    }

    pub(super) fn pagination(&self) -> Result<List, ApiError> {
        Ok(List {
            unpaged: self.boolean("unpaged")?.unwrap_or(false),
            ..self.pageable()
        })
    }
}
