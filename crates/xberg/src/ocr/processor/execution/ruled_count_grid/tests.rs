use super::*;

fn grid_source() -> RgbImage {
    let mut image = RgbImage::from_pixel(1000, 760, image::Rgb([255; 3]));
    for y in [392, 444, 496, 548, 600] {
        for x in 60..=620 {
            image.put_pixel(x, y, image::Rgb([0; 3]));
        }
    }
    for x in [60, 420, 620] {
        for y in 392..=600 {
            image.put_pixel(x, y, image::Rgb([0; 3]));
        }
    }
    for y in [459, 563] {
        // Leave the middle Count cell truly blank. The separate public PNG exercises Tesseract
        // on all three original glyphs.
        for ink_y in y..y + 23 {
            for x in 438..454 {
                image.put_pixel(x, ink_y, image::Rgb([0; 3]));
            }
        }
    }
    image
}

fn read_words() -> [HocrWord; 6] {
    [
        ("Store", 204, 654, 164, 46),
        ("Item", 158, 814, 135, 46),
        ("Count", 876, 814, 184, 46),
        ("hooks", 158, 916, 182, 48),
        ("easels", 156, 1020, 198, 48),
        ("spirit", 156, 1124, 156, 62),
    ]
    .map(|(text, left, top, width, height)| HocrWord {
        text: text.to_owned(),
        left,
        top,
        width,
        height,
        confidence: 90.0,
    })
}

fn prove(source: &RgbImage, words: &[HocrWord]) -> Option<CountGrid> {
    let header = [&words[1], &words[2]];
    let labels: Vec<_> = words[3..6].iter().collect();
    CountGrid::prove(
        source,
        (2000, 1520),
        CountWords {
            header,
            labels: &labels,
        },
        words,
        &SecurityLimits::default(),
        &|| false,
    )
}

#[test]
fn ruled_standalone_count_grid_owns_only_contained_rows_and_skips_blank_cells() {
    let source = grid_source();
    let words = read_words();
    let grid = prove(&source, &words).expect("the three vertical rules cross all five horizontal rules");
    let bounds = grid.bounds;
    assert_eq!(
        (bounds.left, bounds.top, bounds.right, bounds.bottom),
        (120, 784, 1242, 1202)
    );
    assert_eq!(
        grid.crops
            .into_iter()
            .map(|crop| crop.map(|crop| (crop.left, crop.top, crop.right, crop.bottom)))
            .collect::<Vec<_>>(),
        [Some((431, 452, 461, 489)), None, Some((431, 556, 461, 593))]
    );
}

#[test]
fn ruled_standalone_count_grid_does_not_publish_light_or_colored_ink_as_blank() {
    let words = read_words();
    let blank = grid_source();
    assert!(
        prove(&blank, &words)
            .expect("clean paper can represent a blank count")
            .crops[1]
            .is_none()
    );
    for ink in [[180; 3], [0, 0, 255]] {
        let mut occupied = blank.clone();
        for y in 511..533 {
            for x in 438..454 {
                occupied.put_pixel(x, y, image::Rgb(ink));
            }
        }
        assert!(prove(&occupied, &words).is_none(), "ambiguous occupied cell: {ink:?}");
    }
}

#[test]
fn ruled_standalone_count_grid_accepts_an_extra_independently_ruled_row() {
    let mut source = grid_source();
    for x in 60..=620 {
        source.put_pixel(x, 652, image::Rgb([0; 3]));
    }
    for x in [60, 420, 620] {
        for y in 601..=652 {
            source.put_pixel(x, y, image::Rgb([0; 3]));
        }
    }
    let mut words = read_words().to_vec();
    words.push(HocrWord {
        text: "stands".to_owned(),
        top: 1228,
        ..words[3].clone()
    });
    let header = [&words[1], &words[2]];
    let labels: Vec<_> = words[3..].iter().collect();
    let grid = CountGrid::prove(
        &source,
        (2000, 1520),
        CountWords {
            header,
            labels: &labels,
        },
        &words,
        &SecurityLimits::default(),
        &|| false,
    )
    .expect("an additional closed row follows the same two-column grid");
    assert_eq!(grid.crops.len(), 4);
    assert!(matches!(grid.crops.as_slice(), [Some(_), None, Some(_), None]));
    assert_eq!(grid.bounds.bottom, 1306);
}

#[test]
fn ruled_standalone_count_grid_refuses_nonexclusive_or_open_cells() {
    let words = read_words();
    let mut source = grid_source();
    for y in 513..518 {
        source.put_pixel(420, y, image::Rgb([255; 3]));
    }
    assert!(prove(&source, &words).is_none(), "a broken separator cannot own cells");

    let mut words = words.to_vec();
    words.push(HocrWord {
        text: "elsewhere".to_owned(),
        left: 850,
        top: 1000,
        ..words[1].clone()
    });
    assert!(
        prove(&grid_source(), &words).is_none(),
        "a different source word crossed the same grid"
    );
}

#[test]
fn ruled_standalone_count_grid_does_no_work_past_its_budget() {
    let source = grid_source();
    let words = read_words();
    let header = [&words[1], &words[2]];
    let labels: Vec<_> = words[3..6].iter().collect();
    let limits = SecurityLimits {
        max_iterations: 100,
        ..SecurityLimits::default()
    };
    assert!(
        CountGrid::prove(
            &source,
            (2000, 1520),
            CountWords {
                header,
                labels: &labels
            },
            &words,
            &limits,
            &|| false
        )
        .is_none()
    );
    assert!(
        CountGrid::prove(
            &source,
            (2000, 1520),
            CountWords {
                header,
                labels: &labels
            },
            &words,
            &SecurityLimits::default(),
            &|| true
        )
        .is_none()
    );
}

#[test]
fn ruled_standalone_count_grid_respects_the_configured_cell_budget() {
    let source = grid_source();
    let words = read_words();
    let check = |max_table_cells| {
        CountGrid::prove(
            &source,
            (2000, 1520),
            CountWords {
                header: [&words[1], &words[2]],
                labels: &[&words[3], &words[4], &words[5]],
            },
            &words,
            &SecurityLimits {
                max_table_cells,
                ..SecurityLimits::default()
            },
            &|| false,
        )
    };
    assert!(check(7).is_none());
    assert_eq!(
        check(8)
            .expect("one header and three body rows form eight cells")
            .crops
            .len(),
        3
    );
}
