//! A user-readable list of project items an importer could not map exactly.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    pub items: Vec<String>,
}

impl ImportReport {
    pub fn add(&mut self, item: impl Into<String>) {
        self.items.push(item.into());
    }

    pub fn text(&self) -> String {
        if self.items.is_empty() {
            return "No unmapped items were found.\n".into();
        }
        let mut output = String::from("Items to review after import\n\n");
        for item in &self.items {
            output.push_str("- ");
            output.push_str(item);
            output.push('\n');
        }
        output
    }
}
