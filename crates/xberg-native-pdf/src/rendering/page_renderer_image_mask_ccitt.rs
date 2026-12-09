//! Filter checks for CCITT and JBIG2 image masks.

use super::*;

impl PageRenderer {
    /// Return CCITT parameters for an ImageMask stream, if present.
    ///
    /// `/DecodeParms` arrays are positionally aligned with `/Filter`
    /// arrays. CCITT must be the final filter: earlier ASCII/Flate wrappers
    /// have already been removed by `decode_stream_with_encryption`, while a
    /// later filter would incorrectly receive still-compressed fax data from
    /// the stream decoder's intentional CCITT pass-through.
    /// Is this ImageMask's final filter `JBIG2Decode`?
    ///
    /// Mirrors `image_mask_ccitt_params`' filter handling: the codec must be last, since
    /// anything after it would operate on decoded pixels rather than the bitstream.
    pub(super) fn image_mask_is_jbig2(dict: &HashMap<String, Object>) -> bool {
        match dict.get("Filter") {
            Some(Object::Name(name)) => name == "JBIG2Decode",
            Some(Object::Array(filters)) => filters
                .last()
                .and_then(Object::as_name)
                .is_some_and(|name| name == "JBIG2Decode"),
            _ => false,
        }
    }

    pub(super) fn image_mask_ccitt_params(
        dict: &HashMap<String, Object>,
        width: u32,
        height: u32,
        doc: &PdfDocument,
    ) -> Result<Option<crate::decoders::CcittParams>> {
        let (ccitt_index, filter_count) = match dict.get("Filter") {
            Some(Object::Name(name)) if Self::is_ccitt_filter(name) => (0, 1),
            Some(Object::Array(filters)) => {
                let Some(index) = filters
                    .iter()
                    .position(|filter| filter.as_name().is_some_and(Self::is_ccitt_filter))
                else {
                    return Ok(None);
                };
                (index, filters.len())
            }
            _ => return Ok(None),
        };

        if ccitt_index + 1 != filter_count {
            return Err(Error::Image(
                "CCITTFaxDecode must be the final ImageMask filter".to_string(),
            ));
        }
        if width > u16::MAX as u32 {
            return Err(Error::Image(format!(
                "CCITT ImageMask width {width} exceeds decoder limit {}",
                u16::MAX
            )));
        }

        let resolved_params = dict
            .get("DecodeParms")
            .map(|params| {
                let resolved = doc.resolve_object(params).map_err(|error| {
                    Error::Image(format!("Unable to resolve CCITT ImageMask /DecodeParms: {error}"))
                })?;
                if params.as_reference().is_some() && matches!(&resolved, Object::Null) {
                    return Err(Error::Image(
                        "Unable to resolve CCITT ImageMask /DecodeParms: reference resolved to null".to_string(),
                    ));
                }
                Ok(resolved)
            })
            .transpose()?;
        let selected_params = match resolved_params {
            Some(Object::Array(params)) => params
                .get(ccitt_index)
                .map(|params| {
                    let resolved = doc.resolve_object(params).map_err(|error| {
                        Error::Image(format!(
                            "Unable to resolve CCITT ImageMask /DecodeParms array entry: {error}"
                        ))
                    })?;
                    if params.as_reference().is_some() && matches!(&resolved, Object::Null) {
                        return Err(Error::Image(
                            "Unable to resolve CCITT ImageMask /DecodeParms array entry: reference resolved to null"
                                .to_string(),
                        ));
                    }
                    Ok(resolved)
                })
                .transpose()?,
            other => other,
        };
        let params_obj = selected_params.as_ref();
        let params_dict = match params_obj {
            None | Some(Object::Null) => None,
            Some(params) => Some(
                params
                    .as_dict()
                    .ok_or_else(|| Error::Image("CCITT ImageMask /DecodeParms must be a dictionary".to_string()))?,
            ),
        };
        if params_dict
            .and_then(|decode_params| decode_params.get("K"))
            .is_some_and(|value| value.as_integer().is_none())
        {
            return Err(Error::Image(
                "CCITT ImageMask /DecodeParms /K must be an integer".to_string(),
            ));
        }
        Self::validate_ccitt_mask_dimension(params_dict, "Columns", width)?;
        Self::validate_ccitt_mask_dimension(params_dict, "Rows", height)?;

        let mut params = crate::object::extract_ccitt_params_with_width(params_obj, Some(width)).unwrap_or_else(|| {
            crate::decoders::CcittParams {
                // ISO 32000-1 Table 11: absent /K defaults to Group 3 1-D. ~keep
                k: 0,
                columns: width,
                rows: Some(height),
                ..Default::default()
            }
        });
        let has_explicit_k = params_obj
            .and_then(Object::as_dict)
            .is_some_and(|decode_params| decode_params.contains_key("K"));
        if !has_explicit_k {
            // The shared parser currently carries a historical Group 4
            // default; enforce the PDF filter default at this renderer
            // boundary without changing other image-extraction behaviour. ~keep
            params.k = 0;
        }
        // Width and Height are authoritative for an Image XObject. Explicit
        // mismatches were rejected above; normalise omitted values here. ~keep
        params.columns = width;
        params.rows = Some(height);
        Ok(Some(params))
    }

    pub(super) fn validate_ccitt_mask_dimension(
        params: Option<&HashMap<String, Object>>,
        key: &str,
        expected: u32,
    ) -> Result<()> {
        let Some(value) = params.and_then(|decode_params| decode_params.get(key)) else {
            return Ok(());
        };
        let integer = value
            .as_integer()
            .ok_or_else(|| Error::Image(format!("CCITT ImageMask /DecodeParms /{key} must be an integer")))?;
        let actual = u32::try_from(integer)
            .map_err(|_| Error::Image(format!("CCITT ImageMask /DecodeParms /{key} must be positive")))?;
        if actual == 0 {
            if key == "Rows" {
                return Ok(());
            }
            return Err(Error::Image(format!(
                "CCITT ImageMask /DecodeParms /{key} must be positive"
            )));
        }
        if actual != expected {
            return Err(Error::Image(format!(
                "CCITT ImageMask /DecodeParms /{key} {actual} does not match image dimension {expected}"
            )));
        }
        Ok(())
    }

    pub(super) fn is_ccitt_filter(name: &str) -> bool {
        name.eq_ignore_ascii_case("CCITTFaxDecode") || name.eq_ignore_ascii_case("CCF")
    }
}
