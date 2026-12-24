//! In an encrypted file every stream is encrypted under its own object number
//! (ISO 32000-1 §7.6.2), including the ones only reached through a resource:
//! Indexed palettes, ICC profiles, function streams and mesh shading data.
//!
//! The fixture is encrypted with AES-256 revision 5 through the RustCrypto
//! primitives, not through this crate's own key handling.

#[path = "common/rc4_encrypted_pdf.rs"]
mod rc4_encrypted_pdf;

use sha2::{Digest, Sha256};

use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::object::ObjectRef;
use xberg_native_pdf::rendering::{RenderOptions, render_page};

const FILE_KEY: [u8; 32] = [
    0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xB0, 0xB1, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xC0, 0xC1, 0xC2,
    0xC3, 0xC4, 0xC5, 0xC6, 0xC7, 0xD0, 0xD1, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7,
];
const USER_VALIDATION_SALT: [u8; 8] = *b"UVALSLT!";
const USER_KEY_SALT: [u8; 8] = *b"UKEYSLT!";
const OWNER_VALIDATION_SALT: [u8; 8] = *b"OVALSLT!";
const OWNER_KEY_SALT: [u8; 8] = *b"OKEYSLT!";
const STREAM_IV: [u8; 16] = [0x5A; 16];
const PERMS_P: i32 = -1028;

fn sha256(parts: &[&[u8]]) -> Vec<u8> {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().to_vec()
}

fn aes256_cbc_nopad(key: &[u8], iv: &[u8], data: &[u8]) -> Vec<u8> {
    use aes::cipher::{BlockModeEncrypt, KeyIvInit, block_padding::NoPadding};
    let enc = cbc::Encryptor::<aes::Aes256>::new_from_slices(key, iv).expect("key/iv");
    let mut buf = data.to_vec();
    let len = buf.len();
    enc.encrypt_padded::<NoPadding>(&mut buf, len)
        .expect("encrypt")
        .to_vec()
}

fn aes256_cbc_pkcs7(key: &[u8], iv: &[u8], data: &[u8]) -> Vec<u8> {
    use aes::cipher::{BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
    let enc = cbc::Encryptor::<aes::Aes256>::new_from_slices(key, iv).expect("key/iv");
    let mut buf = vec![0u8; data.len() + 16];
    buf[..data.len()].copy_from_slice(data);
    enc.encrypt_padded::<Pkcs7>(&mut buf, data.len())
        .expect("encrypt")
        .to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

fn build_constant_cmyk_icc(l_byte: u8) -> Vec<u8> {
    let in_chan: u8 = 4;
    let out_chan: u8 = 3;
    let grid: u8 = 2;
    let mut lut = Vec::with_capacity(2048);

    lut.extend_from_slice(&0x6d66_7431u32.to_be_bytes());
    lut.extend_from_slice(&0u32.to_be_bytes());
    lut.push(in_chan);
    lut.push(out_chan);
    lut.push(grid);
    lut.push(0);

    let identity: [i32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x0001_0000];
    for v in identity {
        lut.extend_from_slice(&(v as u32).to_be_bytes());
    }
    for _ in 0..in_chan {
        for i in 0..256u16 {
            lut.push(i as u8);
        }
    }
    let grid_size = (grid as usize).pow(in_chan as u32);
    for _ in 0..grid_size {
        lut.push(l_byte);
        lut.push(128);
        lut.push(128);
    }
    for _ in 0..out_chan {
        for i in 0..256u16 {
            lut.push(i as u8);
        }
    }

    let mut profile = vec![0u8; 128];
    let total_size: u32 = 128 + 4 + 12 + lut.len() as u32;
    profile[0..4].copy_from_slice(&total_size.to_be_bytes());
    profile[8..12].copy_from_slice(&0x0240_0000u32.to_be_bytes());
    profile[12..16].copy_from_slice(b"prtr");
    profile[16..20].copy_from_slice(b"CMYK");
    profile[20..24].copy_from_slice(b"Lab ");
    profile[36..40].copy_from_slice(b"acsp");
    profile[64..68].copy_from_slice(&0u32.to_be_bytes());
    profile[68..72].copy_from_slice(&0x0000_F6D6u32.to_be_bytes());
    profile[72..76].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    profile[76..80].copy_from_slice(&0x0000_D32Du32.to_be_bytes());

    profile.extend_from_slice(&1u32.to_be_bytes());
    profile.extend_from_slice(&0x4132_4230u32.to_be_bytes());
    profile.extend_from_slice(&144u32.to_be_bytes());
    profile.extend_from_slice(&(lut.len() as u32).to_be_bytes());
    profile.extend_from_slice(&lut);

    profile
}

/// A dictionary object, or a stream object whose data is encrypted.
enum Body {
    Dictionary(String),
    Stream(String, Vec<u8>),
}

/// An R5 AES-256 file whose user and owner passwords are `password`, holding `objects` as `1 0 R` onwards.
fn encrypted_pdf(password: &[u8], objects: &[Body]) -> Vec<u8> {
    let mut u_entry = sha256(&[password, &USER_VALIDATION_SALT]);
    u_entry.extend_from_slice(&USER_VALIDATION_SALT);
    u_entry.extend_from_slice(&USER_KEY_SALT);
    let ue_entry = aes256_cbc_nopad(&sha256(&[password, &USER_KEY_SALT]), &[0u8; 16], &FILE_KEY);
    let mut o_entry = sha256(&[password, &OWNER_VALIDATION_SALT, &u_entry]);
    o_entry.extend_from_slice(&OWNER_VALIDATION_SALT);
    o_entry.extend_from_slice(&OWNER_KEY_SALT);
    let oe_entry = aes256_cbc_nopad(&sha256(&[password, &OWNER_KEY_SALT, &u_entry]), &[0u8; 16], &FILE_KEY);
    let mut perms_plain = [0u8; 16];
    perms_plain[..4].copy_from_slice(&PERMS_P.to_le_bytes());
    perms_plain[4..8].copy_from_slice(&[0xFF; 4]);
    perms_plain[8] = b'T';
    perms_plain[9..12].copy_from_slice(b"adb");
    let perms_entry = aes256_cbc_nopad(&FILE_KEY, &[0u8; 16], &perms_plain);

    let mut out: Vec<u8> = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        match body {
            Body::Dictionary(dict) => out.extend_from_slice(dict.as_bytes()),
            Body::Stream(entries, plaintext) => {
                let mut data = STREAM_IV.to_vec();
                data.extend_from_slice(&aes256_cbc_pkcs7(&FILE_KEY, &STREAM_IV, plaintext));
                out.extend_from_slice(format!("<< {entries} /Length {} >>\nstream\n", data.len()).as_bytes());
                out.extend_from_slice(&data);
                out.extend_from_slice(b"\nendstream");
            }
        }
        out.extend_from_slice(b"\nendobj\n");
    }
    let encrypt_id = objects.len() + 1;
    offsets.push(out.len());
    out.extend_from_slice(
        format!(
            "{encrypt_id} 0 obj\n<< /Filter /Standard /V 5 /R 5 /Length 256 \
             /CF << /StdCF << /AuthEvent /DocOpen /CFM /AESV3 /Length 32 >> >> \
             /StmF /StdCF /StrF /StdCF /P {PERMS_P} /EncryptMetadata true \
             /O <{}> /U <{}> /OE <{}> /UE <{}> /Perms <{}> >>\nendobj\n",
            hex(&o_entry),
            hex(&u_entry),
            hex(&oe_entry),
            hex(&ue_entry),
            hex(&perms_entry),
        )
        .as_bytes(),
    );
    let xref = out.len();
    let size = encrypt_id + 1;
    out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {size} /Root 1 0 R /Encrypt {encrypt_id} 0 R \
             /ID [<0123456789ABCDEF0123456789ABCDEF> <0123456789ABCDEF0123456789ABCDEF>] >>\n\
             startxref\n{xref}\n%%EOF\n"
        )
        .as_bytes(),
    );
    out
}

/// One 100x100 page painting `content` with `resources`; the objects in `extra` start at `5 0 R`.
fn document(catalog_entries: &str, resources: &str, content: &str, extra: Vec<Body>) -> PdfDocument {
    open(page_pdf(catalog_entries, resources, content, extra))
}

fn page_pdf(catalog_entries: &str, resources: &str, content: &str, extra: Vec<Body>) -> Vec<u8> {
    let mut objects = vec![
        Body::Dictionary(format!("<< /Type /Catalog /Pages 2 0 R {catalog_entries} >>")),
        Body::Dictionary("<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        Body::Dictionary(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << {resources} >> >>"
        )),
        Body::Stream(String::new(), content.as_bytes().to_vec()),
    ];
    objects.extend(extra);
    encrypted_pdf(b"", &objects)
}

fn open(pdf: Vec<u8>) -> PdfDocument {
    let doc = PdfDocument::from_bytes(pdf).expect("parse");
    assert!(
        doc.authenticate(b"").expect("authenticate"),
        "empty password opens the file"
    );
    doc
}

fn centre_colour(doc: &PdfDocument) -> [u8; 3] {
    let page = render_page(doc, 0, &RenderOptions::default()).expect("page renders");
    let pixels = image::load_from_memory(&page.data).expect("PNG decodes").to_rgb8();
    pixels.get_pixel(pixels.width() / 2, pixels.height() / 2).0
}

/// An 8x8 image (the smallest extraction keeps) indexing the red entry of a palette held in its own stream.
fn indexed_image_document() -> PdfDocument {
    document(
        "",
        "/XObject << /Im 5 0 R >>",
        "q 100 0 0 100 0 0 cm /Im Do Q",
        vec![
            Body::Stream(
                "/Type /XObject /Subtype /Image /Width 8 /Height 8 /BitsPerComponent 8 \
                 /ColorSpace [/Indexed /DeviceRGB 1 6 0 R]"
                    .to_string(),
                vec![0; 64],
            ),
            Body::Stream(String::new(), vec![255, 0, 0, 0, 0, 255]),
        ],
    )
}

#[test]
fn indexed_palette_stream_is_decrypted_for_extraction() {
    let images = indexed_image_document().extract_images(0).expect("images extract");
    assert_eq!(images.len(), 1);
    let pixels = images[0].to_dynamic_image().expect("image decodes").to_rgb8();
    assert_eq!(pixels.get_pixel(0, 0).0, [255, 0, 0]);
}

#[test]
fn indexed_palette_stream_is_decrypted_for_rendering() {
    assert_eq!(centre_colour(&indexed_image_document()), [255, 0, 0]);
}

/// A page filled with tint 1 of a Separation whose transform is object `5 0 R`.
fn separation_document(extra: Vec<Body>) -> PdfDocument {
    document(
        "",
        "/ColorSpace << /S [/Separation /Spot /DeviceRGB 5 0 R] >>",
        "/S cs 1 scn 0 0 100 100 re f",
        extra,
    )
}

fn green_calculator() -> Body {
    Body::Stream(
        "/FunctionType 4 /Domain [0 1] /Range [0 1 0 1 0 1]".to_string(),
        b"{ pop 0 1 0 }".to_vec(),
    )
}

#[test]
fn calculator_function_stream_is_decrypted() {
    assert_eq!(
        centre_colour(&separation_document(vec![green_calculator()])),
        [0, 255, 0]
    );
}

#[test]
fn sampled_function_stream_is_decrypted() {
    let sampled = Body::Stream(
        "/FunctionType 0 /Domain [0 1] /Range [0 1 0 1 0 1] /Size [2] /BitsPerSample 8".to_string(),
        vec![0, 255, 0, 0, 255, 0],
    );
    assert_eq!(centre_colour(&separation_document(vec![sampled])), [0, 255, 0]);
}

#[test]
fn stitched_sub_function_stream_is_decrypted() {
    let stitching =
        Body::Dictionary("<< /FunctionType 3 /Domain [0 1] /Functions [6 0 R] /Bounds [] /Encode [0 1] >>".to_string());
    assert_eq!(
        centre_colour(&separation_document(vec![stitching, green_calculator()])),
        [0, 255, 0]
    );
}

#[test]
fn mesh_shading_stream_is_decrypted() {
    // One free-form triangle (flag, x, y, r, g, b per vertex) covering the page in blue.
    let mut mesh = Vec::new();
    for (x, y) in [(0u8, 0u8), (255, 0), (0, 255)] {
        mesh.extend_from_slice(&[0, x, y, 0, 0, 255]);
    }
    let shading = Body::Stream(
        "/ShadingType 4 /ColorSpace /DeviceRGB /BitsPerFlag 8 /BitsPerCoordinate 8 \
         /BitsPerComponent 8 /Decode [0 255 0 255 0 1 0 1 0 1]"
            .to_string(),
        mesh,
    );
    let doc = document("", "/Shading << /Sh 5 0 R >>", "/Sh sh", vec![shading]);
    assert_eq!(centre_colour(&doc), [0, 0, 255]);
}

#[test]
fn output_intent_profile_stream_is_decrypted() {
    let profile = Body::Stream("/N 4".to_string(), build_constant_cmyk_icc(0));
    let doc = document(
        "/OutputIntents [<< /Type /OutputIntent /S /GTS_PDFX /DestOutputProfile 5 0 R >>]",
        "",
        "",
        vec![profile],
    );
    assert!(doc.output_intent_cmyk_profile().is_some());
}

#[test]
fn icc_based_fill_profile_stream_is_decrypted() {
    // The profile maps every CMYK input to black; unprofiled, 0 0 0 0 is white.
    let profile = Body::Stream("/N 4".to_string(), build_constant_cmyk_icc(0));
    let doc = document(
        "",
        "/ColorSpace << /I [/ICCBased 5 0 R] >>",
        "/I cs 0 0 0 0 scn 0 0 100 100 re f",
        vec![profile],
    );
    assert_eq!(centre_colour(&doc), [0, 0, 0]);
}

#[test]
fn axial_shading_function_stream_is_decrypted() {
    let shading =
        Body::Dictionary("<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] /Function 6 0 R >>".to_string());
    let ramp = Body::Stream(
        "/FunctionType 0 /Domain [0 1] /Range [0 1 0 1 0 1] /Size [2] /BitsPerSample 8".to_string(),
        vec![255, 0, 0, 0, 0, 255],
    );
    let doc = document("", "/Shading << /Sh 5 0 R >>", "/Sh sh", vec![shading, ramp]);
    let [red, green, blue] = centre_colour(&doc);
    assert!((120..=135).contains(&red), "red {red}");
    assert_eq!(green, 0);
    assert!((120..=135).contains(&blue), "blue {blue}");
}

#[test]
fn soft_mask_transfer_function_stream_is_decrypted() {
    // The transfer function maps the white mask to zero, so the red fill is masked out.
    let group = Body::Stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Group << /S /Transparency /CS /DeviceGray >>".to_string(),
        b"1 g 0 0 100 100 re f".to_vec(),
    );
    let state = Body::Dictionary("<< /Type /ExtGState /SMask << /S /Luminosity /G 5 0 R /TR 7 0 R >> >>".to_string());
    let transfer = Body::Stream(
        "/FunctionType 4 /Domain [0 1] /Range [0 1]".to_string(),
        b"{ pop 0 }".to_vec(),
    );
    let doc = document(
        "",
        "/ExtGState << /G 6 0 R >>",
        "/G gs 1 0 0 rg 0 0 100 100 re f",
        vec![group, state, transfer],
    );
    assert_eq!(centre_colour(&doc), [255, 255, 255]);
}

#[test]
fn embedded_cid_cmap_stream_is_decrypted() {
    let encoding = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
        /CMapName /Probe-H def /CMapType 1 def\n\
        1 begincodespacerange <00> <FF> endcodespacerange\n\
        1 begincidrange <41> <5A> 34 endcidrange\n\
        endcmap CMapName currentdict /CMap defineresource pop end end";
    let to_unicode = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
        /CMapName /U def /CMapType 2 def\n\
        1 begincodespacerange <00> <FF> endcodespacerange\n\
        1 beginbfrange <41> <5A> <0061> endbfrange\n\
        endcmap CMapName currentdict /CMap defineresource pop end end";
    let doc = document(
        "",
        "/Font << /F 5 0 R >>",
        "BT /F 20 Tf 10 50 Td <414243444546> Tj ET",
        vec![
            Body::Dictionary(
                "<< /Type /Font /Subtype /Type0 /BaseFont /Probe /Encoding 6 0 R /DescendantFonts [7 0 R] \
                 /ToUnicode 9 0 R >>"
                    .to_string(),
            ),
            Body::Stream("/Type /CMap /CMapName /Probe-H".to_string(), encoding.to_vec()),
            Body::Dictionary(
                "<< /Type /Font /Subtype /CIDFontType0 /BaseFont /Probe /FontDescriptor 8 0 R /DW 1000 \
                 /W [34 39 100] /CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 2 >> >>"
                    .to_string(),
            ),
            Body::Dictionary(
                "<< /Type /FontDescriptor /FontName /Probe /Flags 4 /FontBBox [0 0 1000 1000] /ItalicAngle 0 \
                 /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 >>"
                    .to_string(),
            ),
            Body::Stream(String::new(), to_unicode.to_vec()),
        ],
    );
    let spans = doc.extract_spans(0).expect("spans extract");
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].text, "abcdef");
    // Six glyphs of width 100 at 20 points; with the CMap unread they take /DW 1000.
    assert!(
        (spans[0].bbox.width - 12.0).abs() < 1.0,
        "width {}",
        spans[0].bbox.width
    );
}

#[test]
fn output_intent_looked_up_before_authentication_is_read_again() {
    let objects = [
        Body::Dictionary(
            "<< /Type /Catalog /Pages 2 0 R \
             /OutputIntents [<< /Type /OutputIntent /S /GTS_PDFX /DestOutputProfile 3 0 R >>] >>"
                .to_string(),
        ),
        Body::Dictionary("<< /Type /Pages /Kids [] /Count 0 >>".to_string()),
        Body::Stream("/N 4".to_string(), build_constant_cmyk_icc(0)),
    ];
    let doc = PdfDocument::from_bytes(encrypted_pdf(b"secret", &objects)).expect("parse");
    assert!(doc.output_intent_cmyk_profile().is_none());
    assert!(doc.authenticate(b"secret").expect("authenticate"));
    assert!(doc.output_intent_cmyk_profile().is_some());
}

/// Adds an empty object stream and points `startxref` nowhere, so the table is rebuilt and the
/// object-stream sweep parses the encrypted objects next to it.
fn damaged(pdf: Vec<u8>) -> Vec<u8> {
    let find = |needle: &[u8]| pdf.windows(needle.len()).rposition(|w| w == needle).expect("marker");
    let (table, pointer) = (find(b"\nxref"), find(b"startxref"));
    let mut out = pdf[..table].to_vec();
    out.extend_from_slice(b"\n99 0 obj\n<</Type/ObjStm/N 0/First 0/Length 0>>stream\n\nendstream\nendobj");
    out.extend_from_slice(&pdf[table..pointer]);
    out.extend_from_slice(b"startxref\n999999999\n%%EOF\n");
    out
}

#[test]
fn damaged_file_is_not_left_with_encrypted_objects_in_the_cache() {
    let form = Body::Stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 100 100]".to_string(),
        b"0 1 0 rg 0 0 100 100 re f".to_vec(),
    );
    let pdf = page_pdf(
        "",
        "/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> /XObject << /G 5 0 R >>",
        "/G Do BT /F 20 Tf 10 50 Td (Hello) Tj ET",
        vec![form],
    );
    let doc = open(damaged(pdf));
    assert_eq!(doc.extract_text(0).expect("text extracts").trim(), "Hello");
    let page = render_page(&doc, 0, &RenderOptions::default()).expect("page renders");
    let pixels = image::load_from_memory(&page.data).expect("PNG decodes").to_rgb8();
    assert_eq!(pixels.get_pixel(5, 5).0, [0, 255, 0]);
}

#[test]
fn clear_metadata_stream_is_loaded_as_stored() {
    const XMP: &[u8] = b"<x:xmpmeta>clear packet</x:xmpmeta>";
    let pdf = rc4_encrypted_pdf::build(
        "/V 4 /Length 128 /CF << /StdCF << /CFM /V2 /Length 16 >> >> /StmF /StdCF /StrF /StdCF \
         /EncryptMetadata false",
        4,
        16,
        false,
        &[
            "<< /Type /Catalog /Pages 2 0 R /Metadata 3 0 R >>",
            "<< /Type /Pages /Kids [] /Count 0 >>",
        ],
        &[rc4_encrypted_pdf::Stream {
            dictionary: "/Type /Metadata /Subtype /XML",
            data: XMP,
            encrypted: false,
        }],
    );
    let metadata = open(pdf).load_object(ObjectRef::new(3, 0)).expect("metadata loads");
    assert_eq!(metadata.decode_stream_data().expect("decodes"), XMP);
}

#[test]
fn free_object_named_as_a_filter_does_not_restart_the_object_stream_sweep() {
    // `0 0 R` is the free head of the table, so looking it up sweeps the object streams, and the
    // sweep loads the stream that names it because an object stream follows within its window.
    let objects = [
        Body::Dictionary("<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        Body::Dictionary("<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        Body::Dictionary(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R \
             /Resources << /Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> >>"
                .to_string(),
        ),
        Body::Stream(
            "/Filter 0 0 R".to_string(),
            b"BT /F 20 Tf 10 50 Td (Hello) Tj ET".to_vec(),
        ),
        Body::Dictionary("<</Type/ObjStm/N 0/First 0/Length 0>>stream\n\nendstream".to_string()),
    ];
    let doc = open(encrypted_pdf(b"", &objects));
    assert_eq!(doc.extract_text(0).expect("text extracts").trim(), "Hello");
}

#[test]
fn only_the_catalog_metadata_is_read_as_clear_text() {
    const XMP: &[u8] = b"<x:xmpmeta>packet</x:xmpmeta>";
    let metadata = |encrypted| rc4_encrypted_pdf::Stream {
        dictionary: "/Type /Metadata /Subtype /XML",
        data: XMP,
        encrypted,
    };
    let pdf = rc4_encrypted_pdf::build(
        "/V 4 /Length 128 /CF << /StdCF << /CFM /V2 /Length 16 >> >> /StmF /StdCF /StrF /StdCF \
         /EncryptMetadata false",
        4,
        16,
        false,
        &[
            "<< /Type /Catalog /Pages 2 0 R /Metadata 4 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Metadata 5 0 R >>",
        ],
        &[metadata(false), metadata(true)],
    );
    let doc = open(pdf);
    for id in [4, 5] {
        let stream = doc.load_object(ObjectRef::new(id, 0)).expect("metadata loads");
        assert_eq!(stream.decode_stream_data().expect("decodes"), XMP, "object {id}");
    }
}
