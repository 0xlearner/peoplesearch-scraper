//! Site-independent data model.

use serde::{Deserialize, Serialize};

/// A name search, optionally narrowed to a city and/or state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchQuery {
    pub first_name: String,
    pub last_name: String,
    pub city: Option<String>,
    /// Two-letter state code, e.g. `TX`.
    pub state: Option<String>,
    /// 1-based results page.
    pub page: u32,
}

impl SearchQuery {
    pub fn new(first_name: impl Into<String>, last_name: impl Into<String>) -> Self {
        Self {
            first_name: first_name.into(),
            last_name: last_name.into(),
            city: None,
            state: None,
            page: 1,
        }
    }

    pub fn city(mut self, city: impl Into<String>) -> Self {
        self.city = Some(city.into());
        self
    }

    pub fn state(mut self, state: impl Into<String>) -> Self {
        self.state = Some(state.into().to_ascii_uppercase());
        self
    }

    pub fn page(mut self, page: u32) -> Self {
        self.page = page.max(1);
        self
    }

    pub fn full_name(&self) -> String {
        format!("{} {}", self.first_name.trim(), self.last_name.trim())
    }

    /// Full state name for the state code (`TX` -> `Texas`).
    pub fn state_name(&self) -> Option<&'static str> {
        self.state.as_deref().and_then(crate::util::state_name)
    }
}

/// One row of a results page.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PersonSummary {
    pub site: String,
    pub name: String,
    pub age: Option<u32>,
    /// "City, ST" of the current address.
    pub location: Option<String>,
    pub profile_url: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub aliases: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub past_locations: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub phones: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub relatives: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Address {
    pub street: Option<String>,
    pub city: Option<String>,
    pub state: Option<String>,
    pub zip: Option<String>,
    /// As shown on the page.
    pub full: String,
    /// E.g. "Jan 2010 - Mar 2024" when the site gives one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub period: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Phone {
    pub number: String,
    /// Wireless / Landline / VoIP when shown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub carrier: Option<String>,
}

/// A person's detail page.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PersonProfile {
    pub site: String,
    pub url: String,
    pub name: String,
    pub age: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub birth: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub aliases: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_address: Option<Address>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub past_addresses: Vec<Address>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub phones: Vec<Phone>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub emails: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub relatives: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub associates: Vec<String>,
}
