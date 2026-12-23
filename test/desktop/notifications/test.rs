use super::*;

#[test]
fn a_photo_is_added_to_the_toast_and_text_stays_escaped() {
    let _apartment = Apartment::enter().unwrap();
    let xml = |photo| {
        document(
            Activation::Printer(LocalPrinterId(7)),
            "MakerCalc",
            "<Voron> & co",
            photo,
        )
        .and_then(|document| document.GetXml())
        .unwrap()
        .to_string()
    };
    let with_photo = xml(Some("file:///C:/Temp/notice-7.jpg"));
    assert!(with_photo.contains(r#"placement="hero""#));
    assert!(with_photo.contains(r#"src="file:///C:/Temp/notice-7.jpg""#));
    assert!(with_photo.contains("&lt;Voron&gt; &amp; co"));
    assert!(!xml(None).contains("<image"));
}
