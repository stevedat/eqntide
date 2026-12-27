//! Package conversion stages.

use super::*;

/// Package a single equation (`MathNode`) into a complete Flat OPC (`pkg:package`) XML string.
///
/// * `math`: The MathML intermediate tree representation of the equation.
/// * `mode`: Packaging mode ([`FlatOpcMode::ModernOmml`] or [`FlatOpcMode::ModernMathtypeOleEmf`]).
/// * `font_pt`: Point size used for rendering vector EMF dimensions (e.g. `12.0`).
pub fn mathml_to_flat_opc(math: &MathNode, mode: FlatOpcMode, font_pt: f32) -> Result<String> {
    mathml_to_flat_opc_with_metrics(math, mode, font_pt).map(|output| output.xml)
}

/// Package a single equation (`MathNode`) into Flat OPC XML and return any rendered EMF metrics.
pub(crate) fn mathml_to_flat_opc_with_metrics(
    math: &MathNode,
    mode: FlatOpcMode,
    font_pt: f32,
) -> Result<FlatOpcPackageOutput> {
    let mut pkg =
        Element::new(Some(NS_PKG), Some("pkg"), "package").with_nsdecl(Some("pkg"), NS_PKG);

    // 1. /_rels/.rels
    pkg.push(make_xml_part(
        "/_rels/.rels",
        CT_RELATIONSHIPS,
        build_root_rels(),
    ));

    let mut width_pt = None;
    let mut height_pt = None;
    let mut depth_pt = None;

    // 2. /word/_rels/document.xml.rels & 3. /word/document.xml + binary parts
    match mode {
        FlatOpcMode::ModernOmml => {
            build_omml_package_parts(&mut pkg, math)?;
        }
        FlatOpcMode::ModernMathtypeOleEmf => {
            let names = make_mathtype_part_names();

            // Local relationship IDs inside Flat OPC snippet (Word/WPS remaps them into document.xml.rels)
            let ole_rid = format!("rIdOle{}", names.uid);
            let img_rid = format!("rIdImage{}", names.uid);

            let bin_part_name = format!("/word/{}", names.ole_target);
            let img_part_name = format!("/word/{}", names.image_target);

            pkg.push(make_xml_part(
                "/word/_rels/document.xml.rels",
                CT_RELATIONSHIPS,
                build_document_rels(
                    mode,
                    &ole_rid,
                    &img_rid,
                    &names.ole_target,
                    &names.image_target,
                ),
            ));

            let mtef_bytes = mathml_to_mtef_bytes(math)?;
            if mtef_bytes.is_empty() {
                return Err(Error::InvalidMtef("empty MTEF stream generated".into()));
            }
            let native_stream = make_equation_native(&mtef_bytes);
            let ole_bin = make_ole(&native_stream)?;
            // Template record tags (3/5) overlap MTEF version bytes.
            // Pass a complete stream, never let the renderer guess from raw records.
            let complete_mtef = crate::mtef::build_mtef(&mtef_bytes);
            let emf_pic = render_emf_with_mtef(math, font_pt, Some(&complete_mtef))?;
            width_pt = Some(emf_pic.width_pt);
            height_pt = Some(emf_pic.height_pt);
            depth_pt = Some(emf_pic.depth_pt);

            let spoken_alt = crate::docx::mathml_to_alt_text(math);
            let obj_run = crate::docx::make_object_run_with_alt(
                &ole_rid,
                &img_rid,
                &names.shape_id,
                &names.object_id,
                emf_pic.width_pt,
                emf_pic.height_pt,
                emf_pic.depth_pt,
                (!spoken_alt.is_empty()).then_some(spoken_alt.as_str()),
            );
            let doc_el = build_document_xml(mode, obj_run);
            pkg.push(make_xml_part("/word/document.xml", CT_DOCUMENT, doc_el));

            pkg.push(make_binary_part(&bin_part_name, CT_OLEOBJECT, &ole_bin));
            pkg.push(make_binary_part(&img_part_name, CT_EMF, &emf_pic.emf));
        }
    }

    Ok(FlatOpcPackageOutput {
        xml: serialize_flat_opc_package(&pkg),
        width_pt,
        height_pt,
        depth_pt,
    })
}
