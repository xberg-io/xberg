use super::*;
use crate::object::Object;

fn dict(width: i64, height: i64) -> std::collections::HashMap<String, Object> {
    let mut d = std::collections::HashMap::new();
    d.insert("Width".to_string(), Object::Integer(width));
    d.insert("Height".to_string(), Object::Integer(height));
    d
}

#[test]
fn negative_width_or_height_is_an_error_not_a_giant_dimension() {
    assert!(resolve_image_dimensions(None, &dict(-1, 10)).is_err());
    assert!(resolve_image_dimensions(None, &dict(10, -1)).is_err());
}

#[test]
fn width_above_u32_is_an_error_not_truncated() {
    assert!(resolve_image_dimensions(None, &dict(i64::from(u32::MAX) + 1 + 7, 10)).is_err());
}

#[test]
fn in_range_dimensions_resolve() {
    let dims = resolve_image_dimensions(None, &dict(12, 34)).unwrap();
    assert_eq!((dims.width, dims.height), (12, 34));
}

#[test]
fn inline_dimensions_above_u32_are_rejected() {
    let mut d = std::collections::HashMap::new();
    d.insert("Width".to_string(), Object::Integer(i64::from(u32::MAX) + 1 + 4));
    d.insert("Height".to_string(), Object::Integer(4));
    assert!(inline_image_dimensions(&d).is_none());
}
