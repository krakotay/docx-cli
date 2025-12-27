#[cfg(test)]
mod tests {
    use quick_xml::events::{BytesEnd, BytesStart, Event};


    use crate::*;

    #[test]
    fn make_bold_rpr_inserts_b_when_only_bcs_present() {
        let rpr = vec![
            Event::Start(BytesStart::new("w:rPr").into_owned()),
            Event::Empty(BytesStart::new("w:bCs").into_owned()),
            Event::End(BytesEnd::new("w:rPr").into_owned()),
        ];
        let out = make_bold_rpr(Some(&rpr), Some(b"w")).unwrap();

        let mut has_b = false;
        let mut has_bcs = false;
        for ev in &out {
            match ev {
                Event::Start(e) | Event::Empty(e) => {
                    let name = e.name().as_ref().to_vec();
                    let ln = local_name(&name);
                    if ln == b"b" {
                        has_b = true;
                    } else if ln == b"bCs" {
                        has_bcs = true;
                    }
                }
                _ => {}
            }
        }

        assert!(has_b);
        assert!(has_bcs);
    }
}
