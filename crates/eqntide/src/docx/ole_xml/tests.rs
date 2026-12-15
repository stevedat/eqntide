use super::*;

#[test]
fn generated_object_ids_fit_the_office_signed_integer_constraint() {
    for _ in 0..1024 {
        let identifier = new_object_id();
        let value = identifier
            .strip_prefix('_')
            .unwrap()
            .parse::<i32>()
            .unwrap();
        assert!(value > 0);
    }
}

#[test]
fn object_runs_define_distinct_picture_types_and_resolve_their_references() {
    let mut document = Element::new(Some(NS_W), Some("w"), "document");
    for index in 1..=2 {
        document.push(make_object_run(
            &format!("rIdOle{index}"),
            &format!("rIdImg{index}"),
            &format!("_x0000_i{index}"),
            &new_object_id(),
            20.0,
            12.0,
            3.0,
        ));
    }
    let types: Vec<_> = document
        .iter()
        .into_iter()
        .filter(|element| element.is(NS_V, "shapetype"))
        .map(|element| element.attr(None, "id").unwrap())
        .collect();
    assert_eq!(types.len(), 2);
    assert_ne!(types[0], types[1]);
    for run in document.elements() {
        let object = run.find(NS_W, "object").unwrap();
        let definition = object.find(NS_V, "shapetype").unwrap();
        let reference = object
            .find(NS_V, "shape")
            .unwrap()
            .attr(None, "type")
            .unwrap();
        assert_eq!(reference.strip_prefix('#'), definition.attr(None, "id"));
    }
}

#[test]
fn fallback_objects_also_define_their_picture_type() {
    let fallback = crate::mathml_to_omml(&crate::MathNode::leaf("mi", "x")).unwrap();
    let alternate = make_ole_xml(
        "rIdOle1",
        "_x0000_i1",
        &new_object_id(),
        914_400,
        457_200,
        &fallback,
    );
    let object = alternate
        .find(NS_MC, "Choice")
        .unwrap()
        .find(NS_W, "r")
        .unwrap()
        .find(NS_W, "object")
        .unwrap();
    let definition = object.find(NS_V, "shapetype").unwrap();
    let shape = object.find(NS_V, "shape").unwrap();
    assert_eq!(
        shape.attr(None, "type").unwrap().strip_prefix('#'),
        definition.attr(None, "id")
    );
}

#[test]
fn sanitize_document_baselines_respects_max_depth_without_stack_overflow() {
    let make_leaked_run = || {
        let mut run = Element::new(Some(NS_W), Some("w"), "r");
        let mut rpr = Element::new(Some(NS_W), Some("w"), "rPr");
        let mut pos = Element::new(Some(NS_W), Some("w"), "position");
        pos.set_attr(Some(NS_W), Some("w"), "val", "-8");
        rpr.push(pos);
        run.push(rpr);
        let mut text = Element::new(Some(NS_W), Some("w"), "t");
        text.children.push(Node::Text("hello".into()));
        run.push(text);
        run
    };

    // Build a 320-level nested tree with leaked runs at depth 1 (inside limit) and depth 320 (beyond MAX_DEPTH).
    let mut deepest = make_leaked_run();
    for _ in 0..319 {
        let mut wrapper = Element::new(Some(NS_W), Some("w"), "box");
        wrapper.push(deepest);
        deepest = wrapper;
    }
    let mut root = Element::new(Some(NS_W), Some("w"), "document");
    root.push(make_leaked_run());
    root.push(deepest);

    sanitize_document_baselines(&mut root);

    // Shallow run at depth 1 had its leaked negative w:position removed.
    let shallow_run = root.elements().next().unwrap();
    let shallow_rpr = shallow_run.find(NS_W, "rPr").unwrap();
    assert!(shallow_rpr.find(NS_W, "position").is_none());

    // Deep run beyond MAX_DEPTH was cleanly skipped without overflowing the stack.
    let mut cursor = root.elements().nth(1).unwrap();
    for _ in 0..319 {
        cursor = cursor.elements().next().unwrap();
    }
    let deep_rpr = cursor.find(NS_W, "rPr").unwrap();
    assert!(deep_rpr.find(NS_W, "position").is_some());
}

#[test]
fn sanitize_document_baselines_removes_legacy_reset_runs_but_preserves_prose_zwnj() {
    let mut paragraph = Element::new(Some(NS_W), Some("w"), "p");

    // Legitimate Persian text containing U+200C (ZWNJ) must be preserved intact.
    let mut persian_run = Element::new(Some(NS_W), Some("w"), "r");
    let mut persian_text = Element::new(Some(NS_W), Some("w"), "t");
    persian_text
        .children
        .push(Node::Text("می\u{200c}خواهم".into()));
    persian_run.push(persian_text);
    paragraph.push(persian_run);

    // Legacy synthetic EqnTide reset run (`w:position="0"` + ZWNJ-only text) must be removed.
    paragraph.push(make_reset_run());

    let mut root = Element::new(Some(NS_W), Some("w"), "document");
    root.push(paragraph);

    sanitize_document_baselines(&mut root);

    let runs: Vec<&Element> = root.elements().next().unwrap().elements().collect();
    assert_eq!(runs.len(), 1, "legacy reset run should be removed");
    assert_eq!(runs[0].find(NS_W, "t").unwrap().text(), "می\u{200c}خواهم");
}
