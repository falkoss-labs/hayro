use crate::{text, trace};
use hayro_test_support::PdfBuilder;

#[test]
fn property_lists() {
    let pdf = PdfBuilder::with_content(
        "/P << /MCID 0 >> BDC EMC /Span /S BDC /Artifact BMC EMC EMC",
        "/Properties << /S << /MCID 1 /ActualText (fi) >> >>",
    );

    assert_eq!(
        trace(pdf.build()),
        [
            "begin P /MCID 0",
            "end",
            r#"begin Span /ActualText "fi" /MCID 1"#,
            "begin Artifact",
            "end",
            "end",
        ]
    );
}

/// A page with the groups 5 (on) and 6 (off).
fn optional_content(content: &str, resources: &str) -> PdfBuilder {
    PdfBuilder::with_content(content, &format!("/Font << /F 7 0 R >> {resources}"))
        .catalog("/OCProperties << /OCGs [5 0 R 6 0 R] /D << /OFF [6 0 R] >> >>")
        .object(5, "<< /Type /OCG /Name (On) >>")
        .object(6, "<< /Type /OCG /Name (Off) >>")
        .object(7, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
}

fn show(letter: char) -> String {
    format!("BT /F 10 Tf ({letter}) Tj ET ")
}

/// The letters `A`, `B`, ... of those membership dictionaries whose content is visible.
fn visible(ocmds: &[&str], objects: &[(u32, &str)]) -> String {
    let mut content = String::new();
    let mut properties = String::new();

    for (letter, number) in ('A'..).zip(20..).take(ocmds.len()) {
        content.push_str(&format!("/OC /{letter} BDC {}EMC ", show(letter)));
        properties.push_str(&format!("/{letter} {number} 0 R "));
    }

    let mut pdf = optional_content(&content, &format!("/Properties << {properties} >>"));
    for (number, ocmd) in (20..).zip(ocmds) {
        pdf = pdf.object(number, format!("<< /Type /OCMD {ocmd} >>"));
    }
    for (number, body) in objects {
        pdf = pdf.object(*number, body);
    }

    text(pdf.build())
}

#[test]
fn visibility_expressions() {
    let nested = |depth: usize| {
        format!(
            "/VE {}[/Or 5 0 R]{} /OCGs 6 0 R",
            "[/Not ".repeat(depth),
            "]".repeat(depth)
        )
    };

    assert_eq!(
        visible(
            &[
                "/VE [/And 5 0 R 6 0 R]",
                "/VE [/Or 5 0 R 6 0 R]",
                "/VE [/Not 5 0 R] /OCGs 5 0 R",
                "/VE [/Or [/Not 5 0 R] [/And 5 0 R [/Not 6 0 R]]]",
                // One level more than is evaluated, so that `OCGs` applies.
                &nested(32),
                &nested(30),
                "/VE [/And 5 0 R 8 0 R]",
            ],
            &[(8, "[/Not 6 0 R]")],
        ),
        "BDFG"
    );
}

#[test]
fn visibility_expression_with_indirect_operators() {
    assert_eq!(
        visible(
            &[
                "/VE [8 0 R 5 0 R]",
                "/VE [8 0 R 6 0 R]",
                "/VE [9 0 R 5 0 R [8 0 R 6 0 R]]",
                "/VE [10 0 R 5 0 R] /OCGs 6 0 R",
            ],
            &[(8, "/Not"), (9, "/And"), (10, "123")],
        ),
        "BC"
    );
}

#[test]
fn membership_ignores_references_to_no_group() {
    assert_eq!(
        visible(
            &[
                "/OCGs [6 0 R 99 0 R] /P /AnyOn",
                "/OCGs [6 0 R 8 0 R] /P /AnyOn",
                "/OCGs [6 0 R 4 0 R] /P /AnyOn",
                "/OCGs [99 0 R] /P /AllOff",
                "/OCGs 99 0 R /P /AllOff",
                "/OCGs [6 0 R 99 0 R] /P /AllOff",
                "/OCGs [5 0 R 98 0 R] /P /AnyOff",
                "/OCGs 9 0 R /P /AnyOn",
                "/VE [/Or 6 0 R 99 0 R]",
            ],
            &[(8, "null"), (9, "[6 0 R 99 0 R]")],
        ),
        "DEF"
    );
}

#[test]
fn unbalanced_marked_content_stays_in_its_stream() {
    let form = "/Subtype /Form /BBox [0 0 100 100] /Resources << /Font << /F 7 0 R >> /Properties << /Off 6 0 R >> >>";
    let annotation = "/Type /Annot /Subtype /Square /Rect [0 0 100 100]";
    let pdf = optional_content(
        &format!("/OC /On BDC {}/X Do {}EMC /OC /Off BDC {}", show('A'), show('B'), show('C')),
        "/Properties << /On 5 0 R /Off 6 0 R >> /XObject << /X 8 0 R >>",
    )
    .page(
        "/MediaBox [0 0 100 100] /Contents 4 0 R /Annots [10 0 R 11 0 R] /Resources << /Font << /F 7 0 R >> /Properties << /On 5 0 R /Off 6 0 R >> /XObject << /X 8 0 R >> >>",
    )
    .stream(8, form, format!("EMC /OC /Off BDC {}", show('D')))
    .stream(9, form, show('E'))
    .object(10, format!("<< {annotation} /AP << /N 8 0 R >> >>"))
    .object(11, format!("<< {annotation} /AP << /N 9 0 R >> >>"));

    assert_eq!(text(pdf.build()), "ABE");
}

#[test]
fn optional_content_without_configuration() {
    let form = "/Subtype /Form /BBox [0 0 100 100] /Resources << /Font << /F 7 0 R >> >>";
    let pdf = optional_content(
        &format!("/OC /P BDC {}EMC /X Do", show('A')),
        "/Properties << /P 8 0 R >> /XObject << /X 9 0 R >>",
    )
    .catalog("")
    .object(8, "<< /Type /OCMD /VE [/Not 5 0 R] >>")
    .stream(9, &format!("{form} /OC 8 0 R"), show('B'));

    assert_eq!(text(pdf.build()), "AB");
}

#[test]
fn direct_membership_in_properties() {
    let content = ['A', 'B', 'C', 'D'].map(|c| format!("/OC /{c} BDC {}EMC ", show(c)));
    let pdf = optional_content(
        &content.concat(),
        "/Properties <<
            /A << /Type /OCMD /OCGs 6 0 R >>
            /B << /Type /OCMD /OCGs [5 0 R 6 0 R] >>
            /C << /Type /OCMD /OCGs [5 0 R 6 0 R] /P /AllOn >>
            /D << /Type /OCMD /VE [/Not 6 0 R] >>
        >>",
    );

    assert_eq!(text(pdf.build()), "BD");
}
