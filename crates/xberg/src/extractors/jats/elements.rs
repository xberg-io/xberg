//! Article metadata extraction.

use super::metadata::JatsMetadataExtracted;
use super::parser::extract_text_content;
use crate::Result;
use crate::extractors::security::SecurityBudget;
use quick_xml::events::Event;

use crate::utils::xml_utils::EntityReader;

/// Read the article metadata.
pub(super) fn extract_jats_metadata(content: &str, budget: &mut SecurityBudget) -> Result<JatsMetadataExtracted> {
    let mut reader = EntityReader::from_str(content);
    let mut metadata = JatsMetadataExtracted::default();

    let mut in_article_meta = false;
    let mut in_article_title = false;
    let mut in_subtitle = false;
    let mut in_contrib = false;
    let mut in_name = false;
    let mut in_aff = false;
    let mut in_abstract = false;
    let mut in_kwd_group = false;
    let mut in_kwd = false;
    let mut in_history = false;
    let mut in_permissions = false;
    let mut current_author = String::new();
    let mut current_aff = String::new();
    let mut abstract_content = String::new();
    let mut current_contrib_type = String::new();

    // A table cell is read as a unit, so its text is not taken for the abstract around it. ~keep
    let mut in_table = false;
    let mut in_row = false;

    loop {
        budget.step()?;
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                budget.enter()?;
                let tag = e.name().as_ref().to_string();

                match tag.as_str() {
                    "article" => {
                        for attr in e.attributes().flatten() {
                            let key = std::borrow::Cow::Borrowed(attr.key.as_ref());
                            let val = std::borrow::Cow::Borrowed(attr.value.as_ref());
                            budget.check_attr(&key, &val)?;
                            if key == "article-type" {
                                metadata.article_type = Some(val.to_string());
                            }
                        }
                    }
                    "article-meta" => {
                        in_article_meta = true;
                    }
                    "article-title" if in_article_meta => {
                        in_article_title = true;
                    }
                    "subtitle" if in_article_meta => {
                        in_subtitle = true;
                    }
                    "contrib" if in_article_meta => {
                        in_contrib = true;
                        current_author.clear();
                        current_contrib_type.clear();
                        for attr in e.attributes().flatten() {
                            let key = std::borrow::Cow::Borrowed(attr.key.as_ref());
                            let val = std::borrow::Cow::Borrowed(attr.value.as_ref());
                            budget.check_attr(&key, &val)?;
                            if key == "contrib-type" {
                                current_contrib_type = val.to_string();
                            }
                        }
                    }
                    "name" if in_contrib => {
                        in_name = true;
                    }
                    "aff" if in_article_meta => {
                        in_aff = true;
                        current_aff.clear();
                    }
                    "article-id" if in_article_meta => {
                        let mut id_type = String::new();
                        for attr in e.attributes().flatten() {
                            let key = std::borrow::Cow::Borrowed(attr.key.as_ref());
                            let val = std::borrow::Cow::Borrowed(attr.value.as_ref());
                            budget.check_attr(&key, &val)?;
                            if key == "pub-id-type" {
                                id_type = val.to_string();
                            }
                        }

                        let id_text = extract_text_content(&mut reader, budget)?;
                        match id_type.as_str() {
                            "doi" => metadata.doi = Some(id_text),
                            "pii" => metadata.pii = Some(id_text),
                            _ => {}
                        }
                        continue;
                    }
                    "volume" if in_article_meta => {
                        let vol_text = extract_text_content(&mut reader, budget)?;
                        metadata.volume = Some(vol_text);
                        continue;
                    }
                    "issue" if in_article_meta => {
                        let issue_text = extract_text_content(&mut reader, budget)?;
                        metadata.issue = Some(issue_text);
                        continue;
                    }
                    "fpage" | "lpage" if in_article_meta => {
                        let page_text = extract_text_content(&mut reader, budget)?;
                        if let Some(pages) = &mut metadata.pages {
                            pages.push('-');
                            pages.push_str(&page_text);
                        } else {
                            metadata.pages = Some(page_text);
                        }
                        continue;
                    }
                    "pub-date" if in_article_meta => {
                        let date_text = read_publication_date(&mut reader, budget)?;
                        if metadata.publication_date.is_none() {
                            metadata.publication_date = Some(date_text);
                        }
                        continue;
                    }
                    "journal-title" if in_article_meta => {
                        let journal_text = extract_text_content(&mut reader, budget)?;
                        if metadata.journal_title.is_none() {
                            metadata.journal_title = Some(journal_text);
                        }
                        continue;
                    }
                    "abstract" if in_article_meta => {
                        in_abstract = true;
                        abstract_content.clear();
                    }
                    "kwd-group" if in_article_meta => {
                        in_kwd_group = true;
                    }
                    "kwd" if in_kwd_group => {
                        in_kwd = true;
                    }
                    "corresp" if in_article_meta => {
                        let corresp_text = extract_text_content(&mut reader, budget)?;
                        metadata.corresponding_author = Some(corresp_text);
                        continue;
                    }
                    "history" if in_article_meta => {
                        in_history = true;
                    }
                    "date" if in_history => {
                        let mut date_type = String::new();
                        for attr in e.attributes().flatten() {
                            let key = std::borrow::Cow::Borrowed(attr.key.as_ref());
                            let val = std::borrow::Cow::Borrowed(attr.value.as_ref());
                            budget.check_attr(&key, &val)?;
                            if key == "date-type" {
                                date_type = val.to_string();
                            }
                        }
                        let date_text = extract_text_content(&mut reader, budget)?;
                        if !date_text.is_empty() && !date_type.is_empty() {
                            metadata.history_dates.push((date_type, date_text));
                        }
                        continue;
                    }
                    "permissions" if in_article_meta => {
                        in_permissions = true;
                    }
                    "copyright-statement" if in_permissions => {
                        let text = extract_text_content(&mut reader, budget)?;
                        if !text.is_empty() {
                            metadata.copyright_statement = Some(text);
                        }
                        continue;
                    }
                    "license" if in_permissions => {
                        let text = extract_text_content(&mut reader, budget)?;
                        if !text.is_empty() {
                            metadata.license = Some(text);
                        }
                        continue;
                    }
                    "table" => {
                        in_table = true;
                    }
                    // A row can sit in `thead`, `tbody` or `tfoot`, or directly in `table` ~keep
                    "tr" if in_table => {
                        in_row = true;
                    }
                    "td" | "th" if in_row => {
                        super::parser::skip_text_content(&mut reader, budget)?;
                        continue;
                    }
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                budget.leave();
                let tag = e.name().as_ref().to_string();

                match tag.as_str() {
                    "article-meta" => {
                        in_article_meta = false;
                    }
                    "article-title" if in_article_title => {
                        in_article_title = false;
                    }
                    "subtitle" if in_subtitle => {
                        in_subtitle = false;
                    }
                    "contrib" if in_contrib => {
                        if !current_author.is_empty() {
                            metadata.authors.push(current_author.clone());
                            if !current_contrib_type.is_empty() {
                                metadata
                                    .contributor_roles
                                    .push((current_author.clone(), current_contrib_type.clone()));
                            }
                        }
                        in_contrib = false;
                        current_author.clear();
                        current_contrib_type.clear();
                    }
                    "name" if in_name => {
                        in_name = false;
                    }
                    "aff" if in_aff => {
                        if !current_aff.is_empty() {
                            metadata.affiliations.push(current_aff.clone());
                        }
                        in_aff = false;
                        current_aff.clear();
                    }
                    "abstract" if in_abstract => {
                        in_abstract = false;
                        metadata.abstract_text = Some(abstract_content.trim().to_string());
                    }
                    "history" if in_history => {
                        in_history = false;
                    }
                    "permissions" if in_permissions => {
                        in_permissions = false;
                    }
                    "kwd-group" if in_kwd_group => {
                        in_kwd_group = false;
                    }
                    "kwd" if in_kwd => {
                        in_kwd = false;
                    }
                    "table" if in_table => {
                        in_table = false;
                    }
                    "tr" if in_row => {
                        in_row = false;
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(t)) => {
                let decoded: &str = t.as_ref();
                let trimmed = decoded.trim();

                if !trimmed.is_empty() {
                    budget.check_entity(trimmed)?;
                    budget.account_text(trimmed.len())?;
                    if in_article_title && metadata.title.is_empty() {
                        metadata.title.push_str(trimmed);
                    } else if in_subtitle && metadata.subtitle.is_none() {
                        metadata.subtitle = Some(trimmed.to_string());
                    } else if in_name {
                        if !current_author.is_empty() {
                            current_author.push(' ');
                        }
                        current_author.push_str(trimmed);
                    } else if in_aff {
                        if !current_aff.is_empty() {
                            current_aff.push(' ');
                        }
                        current_aff.push_str(trimmed);
                    } else if in_abstract {
                        if !abstract_content.is_empty() {
                            abstract_content.push(' ');
                        }
                        abstract_content.push_str(trimmed);
                    } else if in_kwd {
                        metadata.keywords.push(trimmed.to_string());
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(crate::error::XbergError::parsing(format!("XML parsing error: {}", e)));
            }
            _ => {}
        }
    }

    Ok(metadata)
}

/// The date of a `pub-date` element: `year-month-day` from its parts, or the text of whatever
/// parts it has.
fn read_publication_date(reader: &mut EntityReader<'_>, budget: &mut SecurityBudget) -> Result<String> {
    let [mut year, mut month, mut day] = [const { String::new() }; 3];
    let mut other = String::new();

    loop {
        budget.step()?;
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                budget.enter()?;
                let name = e.local_name();
                let part = match name.as_ref() {
                    "year" => &mut year,
                    "month" => &mut month,
                    "day" => &mut day,
                    _ => &mut other,
                };
                let text = extract_text_content(reader, budget)?;
                part.push_str(text.trim());
            }
            Ok(Event::Text(t)) => {
                let text = t.as_ref().trim();
                budget.account_text(text.len())?;
                other.push_str(text);
            }
            Ok(Event::End(_)) => {
                budget.leave();
                break;
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(crate::XbergError::parsing(format!("Invalid JATS XML: {e}"))),
            _ => {}
        }
    }

    if !year.is_empty() && !month.is_empty() && !day.is_empty() {
        return Ok(format!("{year}-{month:0>2}-{day:0>2}"));
    }
    let parts = [year, month, day, other];
    Ok(parts
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" "))
}
