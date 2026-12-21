use super::{decode_base64, decode_data_url_bytes, encode_base64};

#[test]
fn base64_and_data_url_roundtrip_and_reject_invalid() {
    for raw in [
        b"".as_slice(),
        b"f",
        b"fo",
        b"foo",
        b"foob",
        b"fooba",
        b"foobar",
        &[0, 1, 254, 255],
    ] {
        let encoded = encode_base64(raw);
        assert_eq!(decode_base64(&encoded).unwrap(), raw);
        let url = format!("data:image/png;base64,{encoded}");
        assert_eq!(decode_data_url_bytes(&url).unwrap(), raw);
    }
    assert!(decode_base64("abc").is_err());
    assert!(decode_base64("ab$d").is_err());
    assert!(decode_data_url_bytes("not-a-url").is_err());
    assert!(decode_data_url_bytes("data:text/plain,hello").is_err());
    assert!(decode_data_url_bytes("image/png;base64,Zm9v").is_err());
    assert!(decode_data_url_bytes("data:;base64,Zm9v").is_err());
}
