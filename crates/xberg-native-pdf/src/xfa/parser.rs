//! XFA (XML Forms Architecture) parser.
//!
//! This module parses XFA form data from PDF documents. XFA is an XML-based
//! form specification used in some PDFs, particularly government and financial forms.
//!
//! # XFA Packet Structure
//!
//! XFA forms contain several XML packets:
//! - **template**: Form structure and field definitions
//! - **datasets**: Form data values
//! - **config**: Configuration settings
//! - **form**: Runtime form state
//!
//! # Limitations
//!
//! This parser supports static XFA conversion only:
//! - Extracts field definitions and values
//! - Does NOT support dynamic XFA features (scripts, calculations)
//! - Does NOT support complex layouts (tables, grids)

use crate::error::{Error, Result};
use quick_xml::Reader;
use quick_xml::events::Event;
use std::collections::HashMap;

/// US Letter page width in points (8.5 inches × 72 points/inch).
const LETTER_WIDTH: f32 = 612.0;
/// US Letter page height in points (11 inches × 72 points/inch).
const LETTER_HEIGHT: f32 = 792.0;

/// Deepest element nesting read from a template or datasets packet.
const MAX_XFA_DEPTH: usize = 256;
/// Most fields, or dataset values, read from one form.
const MAX_XFA_FIELDS: usize = 100_000;
/// Most bytes of binding paths built for one form. Every field repeats its ancestors' names, so
/// the paths can grow far past the size of the XML.
const MAX_XFA_BINDING_BYTES: usize = 16 * 1024 * 1024;
/// Most bytes of dataset values copied into the fields of one form. Every field that matches a
/// value holds its own copy, as does its page's copy of the field.
const MAX_XFA_VALUE_BYTES: usize = 16 * 1024 * 1024;

fn check_xfa_limit(limit: &'static str, value: usize, max: usize) -> Result<()> {
    if value > max {
        return Err(Error::LimitExceeded {
            limit,
            value: value as u64,
            max: max as u64,
            filter: None,
        });
    }
    Ok(())
}

/// XFA field type extracted from template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XfaFieldType {
    /// Text field (textEdit)
    Text,
    /// Numeric field (numericEdit)
    Numeric,
    /// Date field (dateTimeEdit)
    DateTime,
    /// Checkbox (checkButton)
    Checkbox,
    /// Radio button group (choiceList with appearance=minimal)
    RadioGroup,
    /// Drop-down list (choiceList)
    DropDown,
    /// List box (choiceList with appearance=full)
    ListBox,
    /// Button (button)
    Button,
    /// Signature field (signature)
    Signature,
    /// Image field (imageEdit)
    Image,
    /// Barcode field (barcode)
    Barcode,
    /// Unknown field type
    Unknown(String),
}

impl XfaFieldType {
    /// Parse from XFA UI element name.
    pub fn from_xfa_name(name: &str) -> Self {
        match name {
            "textEdit" => Self::Text,
            "numericEdit" => Self::Numeric,
            "dateTimeEdit" => Self::DateTime,
            "checkButton" => Self::Checkbox,
            "choiceList" => Self::DropDown,
            "button" => Self::Button,
            "signature" => Self::Signature,
            "imageEdit" => Self::Image,
            "barcode" => Self::Barcode,
            _ => Self::Unknown(name.to_string()),
        }
    }
}

/// An option in a choice field (dropdown, list box, radio group).
#[derive(Debug, Clone)]
pub struct XfaOption {
    /// Display text
    pub text: String,
    /// Value when selected
    pub value: String,
}

/// A field extracted from XFA template.
#[derive(Debug, Clone)]
pub struct XfaField {
    /// Field name
    pub name: String,
    /// Full path/binding (e.g., `topmostSubform[0].Page1[0].field1[0]`)
    pub binding: String,
    /// Field type
    pub field_type: XfaFieldType,
    /// Tooltip/caption
    pub tooltip: Option<String>,
    /// Caption text
    pub caption: Option<String>,
    /// Default value
    pub default_value: Option<String>,
    /// Current value from datasets
    pub value: Option<String>,
    /// Options for choice fields
    pub options: Vec<XfaOption>,
    /// Is field required
    pub required: bool,
    /// Is field read-only
    pub readonly: bool,
    /// Maximum length (for text fields)
    pub max_length: Option<u32>,
    /// Width hint
    pub width: Option<f32>,
    /// Height hint
    pub height: Option<f32>,
    /// X position hint
    pub x: Option<f32>,
    /// Y position hint
    pub y: Option<f32>,
}

impl XfaField {
    /// Create a new XFA field.
    pub fn new(name: impl Into<String>, binding: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            binding: binding.into(),
            field_type: XfaFieldType::Text,
            tooltip: None,
            caption: None,
            default_value: None,
            value: None,
            options: Vec::new(),
            required: false,
            readonly: false,
            max_length: None,
            width: None,
            height: None,
            x: None,
            y: None,
        }
    }
}

/// A page extracted from XFA template.
#[derive(Debug, Clone)]
pub struct XfaPage {
    /// Page name
    pub name: String,
    /// Fields on this page
    pub fields: Vec<XfaField>,
    /// Width in points
    pub width: f32,
    /// Height in points
    pub height: f32,
}

impl Default for XfaPage {
    fn default() -> Self {
        Self {
            name: String::new(),
            fields: Vec::new(),
            width: LETTER_WIDTH,
            height: LETTER_HEIGHT,
        }
    }
}

/// Parsed XFA form.
#[derive(Debug, Clone, Default)]
pub struct XfaForm {
    /// Form name/title
    pub name: Option<String>,
    /// Pages in the form
    pub pages: Vec<XfaPage>,
    /// All fields (flattened)
    pub fields: Vec<XfaField>,
    /// Field values from datasets (binding -> value)
    pub dataset_values: HashMap<String, String>,
    /// Raw template XML (for debugging)
    pub template_xml: Option<String>,
    /// Raw datasets XML (for debugging)
    pub datasets_xml: Option<String>,
}

impl XfaForm {
    /// Get a field by name.
    pub fn get_field(&self, name: &str) -> Option<&XfaField> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// Get a field by binding path.
    pub fn get_field_by_binding(&self, binding: &str) -> Option<&XfaField> {
        self.fields.iter().find(|f| f.binding == binding)
    }

    /// Get total number of fields.
    pub fn field_count(&self) -> usize {
        self.fields.len()
    }
}

/// XFA parser.
pub struct XfaParser {
    /// Parsed form
    form: XfaForm,
    /// Current parsing context stack (element names)
    context_stack: Vec<String>,
    /// Current binding path parts
    binding_parts: Vec<String>,
    /// Bytes of binding paths built so far.
    binding_bytes: usize,
    /// The first dataset binding, in document order, that ends in each element name.
    leaf_bindings: HashMap<String, String>,
}

impl Default for XfaParser {
    fn default() -> Self {
        Self::new()
    }
}

/// Parser state carried between the events of the template packet.
#[derive(Default)]
struct TemplateState {
    field: Option<XfaField>,
    page: Option<XfaPage>,
    in_items: bool,
    option_text: String,
    option_value: String,
    /// For each open subform, whether it added a binding part.
    subform_bound: Vec<bool>,
}

/// Set a field's value from the datasets, by its exact binding or else by its name.
fn apply_dataset_value(
    field: &mut XfaField,
    values: &HashMap<String, String>,
    leaves: &HashMap<String, String>,
    value_bytes: &mut usize,
) -> Result<()> {
    let value = values.get(&field.binding).or_else(|| {
        // Try partial match (XFA bindings can be complex) ~keep
        leaves
            .get(&format!("{}[0]", field.name))
            .and_then(|binding| values.get(binding))
    });
    if let Some(value) = value {
        *value_bytes = value_bytes.saturating_add(value.len());
        check_xfa_limit("xfa_value_bytes", *value_bytes, MAX_XFA_VALUE_BYTES)?;
        field.value = Some(value.clone());
    }
    Ok(())
}

impl XfaParser {
    /// Create a new parser.
    pub fn new() -> Self {
        Self {
            form: XfaForm::default(),
            context_stack: Vec::new(),
            binding_parts: Vec::new(),
            binding_bytes: 0,
            leaf_bindings: HashMap::new(),
        }
    }

    /// Parse XFA data from raw bytes.
    ///
    /// The XFA data may be a single XML stream or an array of packets.
    pub fn parse(&mut self, xfa_data: &[u8]) -> Result<XfaForm> {
        // A truncated or rejected packet leaves elements open and fields behind. ~keep
        *self = Self::new();
        let xml_str = String::from_utf8_lossy(xfa_data);
        self.form.template_xml = Some(xml_str.to_string());

        if xml_str.contains("<xdp:xdp") || xml_str.contains("<xfa:datasets") {
            self.parse_xdp(&xml_str)?;
        } else if xml_str.contains("<template") {
            self.parse_template(&xml_str)?;
        } else if xml_str.contains("<xfa:data") || xml_str.contains("<data>") {
            self.parse_datasets(&xml_str)?;
        }

        self.apply_dataset_values()?;

        Ok(std::mem::take(&mut self.form))
    }

    /// Parse XFA packets from a PDF XFA array.
    ///
    /// XFA in PDFs can be an array: [name1, stream1, name2, stream2, ...]
    pub fn parse_packets(&mut self, packets: &[(String, Vec<u8>)]) -> Result<XfaForm> {
        *self = Self::new();
        for (name, data) in packets {
            let xml_str = String::from_utf8_lossy(data);

            match name.as_str() {
                "template" => {
                    self.form.template_xml = Some(xml_str.to_string());
                    self.parse_template(&xml_str)?;
                }
                "datasets" => {
                    self.form.datasets_xml = Some(xml_str.to_string());
                    self.parse_datasets(&xml_str)?;
                }
                // Other packets (config, form, etc.) are not needed for static conversion ~keep
                _ => {}
            }
        }

        self.apply_dataset_values()?;

        Ok(std::mem::take(&mut self.form))
    }

    fn charge_binding(&mut self, len: usize) -> Result<()> {
        self.binding_bytes = self.binding_bytes.saturating_add(len);
        check_xfa_limit("xfa_binding_bytes", self.binding_bytes, MAX_XFA_BINDING_BYTES)
    }

    /// Parse a complete XDP document.
    fn parse_xdp(&mut self, xml: &str) -> Result<()> {
        const TEMPLATE_CLOSE_TAG: &str = "</template>";
        const DATASETS_CLOSE_TAG: &str = "</xfa:datasets>";

        // The closing-tag search MUST start at `xml[start..]`, not `xml[..]`.
        // A raw substring search over the whole document can find a stray
        // occurrence of the literal closing tag (e.g. inside preceding text,
        // a comment, or another packet) that appears *before* the opening
        // tag this block is for, giving `end < start`. Slicing
        // `xml[start..end + tag.len()]` then panics with "slice index starts
        // at N but ends at M" instead of a recoverable parse error. Searching
        // within `xml[start..]` guarantees any match is at or after `start`. ~keep
        if let Some(template_start) = xml.find("<template")
            && let Some(template_end_rel) = xml[template_start..].find(TEMPLATE_CLOSE_TAG)
        {
            let template_end = template_start + template_end_rel + TEMPLATE_CLOSE_TAG.len();
            let template_xml = &xml[template_start..template_end];
            self.parse_template(template_xml)?;
        }

        if let Some(data_start) = xml.find("<xfa:datasets")
            && let Some(data_end_rel) = xml[data_start..].find(DATASETS_CLOSE_TAG)
        {
            let data_end = data_start + data_end_rel + DATASETS_CLOSE_TAG.len();
            let datasets_xml = &xml[data_start..data_end];
            self.form.datasets_xml = Some(datasets_xml.to_string());
            self.parse_datasets(datasets_xml)?;
        }

        Ok(())
    }

    /// Parse the template packet.
    fn parse_template(&mut self, xml: &str) -> Result<()> {
        let mut reader = Reader::from_str(xml);
        reader.config_mut().trim_text(true);

        let mut state = TemplateState::default();

        loop {
            match reader.read_event() {
                Ok(Event::Start(ref e)) => self.open_template_element(e, &mut state)?,
                Ok(Event::Empty(ref e)) => {
                    self.open_template_element(e, &mut state)?;
                    self.close_template_element(e.local_name().as_ref(), &mut state);
                }
                Ok(Event::Text(e)) => self.read_template_text(e.xml11_content().to_string(), &mut state),
                Ok(Event::End(ref e)) => self.close_template_element(e.local_name().as_ref(), &mut state),
                Ok(Event::Eof) => break,
                Err(e) => {
                    return Err(Error::InvalidPdf(format!("XFA template parse error: {}", e)));
                }
                _ => {}
            }
        }

        if let Some(page) = state.page
            && !page.fields.is_empty()
        {
            self.form.pages.push(page);
        }

        Ok(())
    }

    /// Handle a start or empty element of the template packet.
    fn open_template_element(
        &mut self,
        e: &quick_xml::events::BytesStart<'_>,
        state: &mut TemplateState,
    ) -> Result<()> {
        check_xfa_limit("xfa_depth", self.context_stack.len() + 1, MAX_XFA_DEPTH)?;
        let local_name = e.local_name().as_ref().to_string();

        match local_name.as_str() {
            "subform" => self.open_subform(e, state),
            "field" => {
                check_xfa_limit("xfa_fields", self.form.fields.len() + 1, MAX_XFA_FIELDS)?;
                let field = self.new_template_field(e);
                self.charge_binding(field.binding.len())?;
                state.field = Some(field);
            }
            "textEdit" | "numericEdit" | "dateTimeEdit" | "checkButton" | "choiceList" | "button" | "signature"
            | "imageEdit" | "barcode" => {
                if let Some(ref mut field) = state.field {
                    field.field_type = XfaFieldType::from_xfa_name(&local_name);
                }
            }
            "items" => state.in_items = true,
            _ => {}
        }

        self.context_stack.push(local_name);
        Ok(())
    }

    /// Extend the binding path with a named subform, which may also start a page.
    fn open_subform(&mut self, e: &quick_xml::events::BytesStart<'_>, state: &mut TemplateState) {
        let name = self.get_attribute(e, "name");
        state.subform_bound.push(name.is_some());
        let Some(name) = name else {
            return;
        };
        self.binding_parts.push(format!("{}[0]", name));

        if name.contains("Page") || state.page.is_none() {
            state.page = Some(XfaPage {
                name,
                ..Default::default()
            });
        }
    }

    /// Build the field described by a `field` element and its geometry attributes.
    fn new_template_field(&self, e: &quick_xml::events::BytesStart<'_>) -> XfaField {
        let name = self.get_attribute(e, "name").unwrap_or_default();
        let mut binding = self.binding_parts.join(".");
        if !binding.is_empty() {
            binding.push('.');
        }
        binding.push_str(&format!("{}[0]", name));

        let mut field = XfaField::new(&name, binding);

        let dimension = |key| self.get_attribute(e, key).map(|value| self.parse_dimension(&value));
        if let Some(width) = dimension("w") {
            field.width = width;
        }
        if let Some(height) = dimension("h") {
            field.height = height;
        }
        if let Some(x) = dimension("x") {
            field.x = x;
        }
        if let Some(y) = dimension("y") {
            field.y = y;
        }

        field
    }

    /// Assign character data to the pending option or the current field, by its parent element.
    fn read_template_text(&self, text: String, state: &mut TemplateState) {
        let Some(parent) = self.context_stack.last() else {
            return;
        };

        if state.in_items && parent == "text" {
            state.option_text = text.clone();
            state.option_value = text;
            return;
        }
        let Some(ref mut field) = state.field else {
            return;
        };

        match parent.as_str() {
            "caption" | "text" => {
                if field.caption.is_none() && !state.in_items && self.context_stack.iter().any(|s| s == "caption") {
                    field.caption = Some(text);
                }
            }
            "toolTip" => field.tooltip = Some(text),
            "value" => {
                if field.default_value.is_none() {
                    field.default_value = Some(text);
                }
            }
            _ => {}
        }
    }

    /// Handle an end element of the template packet.
    fn close_template_element(&mut self, local_name: &str, state: &mut TemplateState) {
        match local_name {
            "subform" => {
                if state.subform_bound.pop() == Some(true) {
                    self.binding_parts.pop();
                }
            }
            "field" => {
                if let Some(field) = state.field.take() {
                    self.form.fields.push(field.clone());
                    if let Some(ref mut page) = state.page {
                        page.fields.push(field);
                    }
                }
            }
            "items" => state.in_items = false,
            "text" if state.in_items => {
                if let Some(ref mut field) = state.field {
                    field.options.push(XfaOption {
                        text: state.option_text.clone(),
                        value: state.option_value.clone(),
                    });
                }
                state.option_text.clear();
                state.option_value.clear();
            }
            _ => {}
        }

        self.context_stack.pop();
    }

    /// Parse the datasets packet.
    fn parse_datasets(&mut self, xml: &str) -> Result<()> {
        let mut reader = Reader::from_str(xml);
        reader.config_mut().trim_text(true);

        let mut path_stack: Vec<String> = Vec::new();
        let mut current_text = String::new();

        loop {
            match reader.read_event() {
                Ok(Event::Start(ref e)) => {
                    let local_name = e.local_name().as_ref().to_string();

                    if local_name != "xfa" && local_name != "datasets" && local_name != "data" {
                        check_xfa_limit("xfa_depth", path_stack.len() + 1, MAX_XFA_DEPTH)?;
                        path_stack.push(format!("{}[0]", local_name));
                    }
                }
                Ok(Event::Text(e)) => {
                    current_text = e.xml11_content().to_string();
                }
                Ok(Event::End(ref e)) => {
                    let local_name = e.local_name().as_ref().to_string();

                    if local_name != "xfa" && local_name != "datasets" && local_name != "data" {
                        if !current_text.is_empty() && !path_stack.is_empty() {
                            self.record_dataset_value(&path_stack, &current_text)?;
                        }
                        current_text.clear();
                        path_stack.pop();
                    }
                }
                Ok(Event::Eof) => break,
                Err(e) => {
                    return Err(Error::InvalidPdf(format!("XFA datasets parse error: {}", e)));
                }
                _ => {}
            }
        }

        Ok(())
    }

    /// Store the value of the element at `path` under its binding.
    fn record_dataset_value(&mut self, path: &[String], value: &str) -> Result<()> {
        let binding = path.join(".");
        self.charge_binding(binding.len())?;
        if path.len() > 1
            && let Some(leaf) = path.last()
        {
            self.leaf_bindings
                .entry(leaf.clone())
                .or_insert_with(|| binding.clone());
        }
        self.form.dataset_values.insert(binding, value.to_string());
        check_xfa_limit("xfa_fields", self.form.dataset_values.len(), MAX_XFA_FIELDS)
    }

    /// Apply dataset values to fields.
    fn apply_dataset_values(&mut self) -> Result<()> {
        let values = &self.form.dataset_values;
        let leaves = &self.leaf_bindings;
        let page_fields = self.form.pages.iter_mut().flat_map(|page| page.fields.iter_mut());
        let mut value_bytes = 0;
        for field in self.form.fields.iter_mut().chain(page_fields) {
            apply_dataset_value(field, values, leaves, &mut value_bytes)?;
        }
        Ok(())
    }

    /// Get an attribute value from an element.
    fn get_attribute<'a>(&self, e: &'a quick_xml::events::BytesStart<'a>, name: &str) -> Option<String> {
        for attr in e.attributes().flatten() {
            if attr.key.as_ref() == name {
                return Some(attr.value.to_string());
            }
        }
        None
    }

    /// Parse a dimension value (e.g., "72pt", "1in", "2.5cm").
    fn parse_dimension(&self, value: &str) -> Option<f32> {
        let value = value.trim();

        if let Some(stripped) = value.strip_suffix("pt") {
            stripped.parse().ok()
        } else if let Some(stripped) = value.strip_suffix("in") {
            stripped.parse::<f32>().ok().map(|v| v * 72.0)
        } else if let Some(stripped) = value.strip_suffix("cm") {
            stripped.parse::<f32>().ok().map(|v| v * 72.0 / 2.54)
        } else if let Some(stripped) = value.strip_suffix("mm") {
            stripped.parse::<f32>().ok().map(|v| v * 72.0 / 25.4)
        } else {
            // Assume points ~keep
            value.parse().ok()
        }
    }
}

/// Check if data appears to be XFA content.
pub fn is_xfa_data(data: &[u8]) -> bool {
    let s = String::from_utf8_lossy(data);
    s.contains("<template") || s.contains("<xfa:") || s.contains("<xdp:xdp")
}

#[cfg(test)]
mod tests;
