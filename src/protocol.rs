use serde::{Deserialize, Serialize};

/// One element of an app's accessibility tree, indexed for the `act` call.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Label {
    /// Index in the most recent `observe` of the same app. Valid until the next observe.
    #[serde(rename = "i")]
    pub index: usize,
    pub role: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub enabled: bool,
}

impl Label {
    /// The human-visible name: title, else description, else empty.
    pub fn name(&self) -> &str {
        if !self.title.is_empty() {
            return &self.title;
        }
        if let Some(description) = self.description.as_deref() {
            if !description.is_empty() {
                return description;
            }
        }
        self.identifier.as_deref().unwrap_or("")
    }

    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WindowInfo {
    pub title: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    pub app: String,
    pub pid: i32,
    pub window: WindowInfo,
    /// Indexed accessibility tree, one element per line: `0 window "Calculator" ...`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ax: Option<String>,
    pub labels: Vec<Label>,
    /// PNG of the display, only when the caller asked for a screenshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screenshot_png_base64: Option<String>,
}
