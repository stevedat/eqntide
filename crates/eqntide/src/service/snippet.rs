//! Selective snippet encoding and returned artifact bytes.

use super::*;
use crate::{
    mathml_to_mtef_bytes, mathml_to_omml_xml, render_emf, render_emf_with_mtef, render_preview,
    render_svg,
};

/// Convert a single equation snippet between supported formats (`omml`, `mathtype`,
/// `flat_opc_*`, `mathml`, `latex`, `emf`, `png`, `picture`, `pptx_omml`).
pub fn convert_snippet(
    req: &ConvertSnippetRequest,
) -> std::result::Result<ConvertSnippetResponse, ServiceError> {
    if !req.font_pt.is_finite() || !(1.0..=200.0).contains(&req.font_pt) {
        return Err(ServiceError::new(
            ServiceErrorKind::InvalidInput,
            "font_pt must be a finite number between 1.0 and 200.0",
        ));
    }
    let math = decode_input_to_mathml(&req.data, req.from.as_str()).map_err(|err| {
        ServiceError::new(
            ServiceErrorKind::Unsupported,
            format!("failed to parse input equation: {err}"),
        )
    })?;
    let mut response = ConvertSnippetResponse {
        result: String::new(),
        target_mode: None,
        artifacts: Vec::new(),
        omml: None,
        mathml: None,
        latex: None,
        width_pt: None,
        height_pt: None,
        depth_pt: None,
    };
    response.result = match req.to.as_str() {
        "flat_opc_omml" => {
            if let Some(reason) = crate::omml::check_omml_unsupported(&math) {
                return Err(ServiceError::new(
                    ServiceErrorKind::Unsupported,
                    format!("{reason} is not supported in OMML"),
                ));
            }
            mathml_to_flat_opc(&math, FlatOpcMode::ModernOmml, req.font_pt)
        }
        "flat_opc_mathtype" => {
            if let Some(reason) = crate::mtef::check_mathtype_unsupported(&math) {
                return Err(ServiceError::new(
                    ServiceErrorKind::Unsupported,
                    format!("{reason} is not supported in MathType"),
                ));
            }
            mathml_to_flat_opc_with_metrics(&math, FlatOpcMode::ModernMathtypeOleEmf, req.font_pt)
                .map(|packaged| {
                    response.width_pt = packaged.width_pt;
                    response.height_pt = packaged.height_pt;
                    response.depth_pt = packaged.depth_pt;
                    packaged.xml
                })
        }
        "mathtype" => {
            if let Some(reason) = crate::mtef::check_mathtype_unsupported(&math) {
                return Err(ServiceError::new(
                    ServiceErrorKind::Unsupported,
                    format!("{reason} is not supported in MathType"),
                ));
            }
            let mtef = mathml_to_mtef_bytes(&math)
                .ok()
                .map(|records| crate::mtef::build_mtef(&records));
            if let Ok(pic) = render_emf_with_mtef(&math, req.font_pt, mtef.as_deref()) {
                response.artifacts.push(GeneratedArtifact {
                    kind: ArtifactKind::Emf,
                    bytes: pic.emf,
                    best_effort: true,
                });
                response.width_pt = Some(pic.width_pt);
                response.height_pt = Some(pic.height_pt);
                response.depth_pt = Some(pic.depth_pt);
            }

            mathml_to_flat_opc(&math, FlatOpcMode::ModernMathtypeOleEmf, req.font_pt)
        }
        "picture" => {
            if let Some(reason) = crate::mtef::check_mathtype_unsupported(&math) {
                return Err(ServiceError::new(
                    ServiceErrorKind::Unsupported,
                    format!("{reason} is not supported in MathType"),
                ));
            }
            let mtef = mathml_to_mtef_bytes(&math)
                .ok()
                .map(|records| crate::mtef::build_mtef(&records));
            let pic = render_emf_with_mtef(&math, req.font_pt, mtef.as_deref()).map_err(|err| {
                ServiceError::new(
                    ServiceErrorKind::Execution,
                    format!("EMF render failed: {err}"),
                )
            })?;
            let png = render_preview(&math, req.font_pt).map_err(|err| {
                ServiceError::new(
                    ServiceErrorKind::Execution,
                    format!("PNG render failed: {err}"),
                )
            })?;
            response.artifacts = vec![
                GeneratedArtifact {
                    kind: ArtifactKind::Emf,
                    bytes: pic.emf,
                    best_effort: false,
                },
                GeneratedArtifact {
                    kind: ArtifactKind::Png,
                    bytes: png.png,
                    best_effort: false,
                },
            ];
            response.target_mode = Some("mathtype".into());
            response.width_pt = Some(pic.width_pt);
            response.height_pt = Some(pic.height_pt);
            response.depth_pt = Some(pic.depth_pt);
            response.mathml = Some(math.to_xml());
            response.latex = Some(math.to_latex());
            Ok(String::new())
        }
        "pptx_omml" => {
            if let Some(reason) = crate::omml::check_omml_unsupported(&math) {
                return Err(ServiceError::new(
                    ServiceErrorKind::Unsupported,
                    format!("{reason} is not supported in OMML"),
                ));
            }
            let omml = mathml_to_omml_xml(&math).map_err(|err| {
                ServiceError::new(
                    ServiceErrorKind::Execution,
                    format!("OMML conversion failed: {err}"),
                )
            })?;
            let pptx_bytes = pptx_omml::build_omml_pptx(&math, req.font_pt).map_err(|err| {
                ServiceError::new(
                    ServiceErrorKind::Execution,
                    format!("PPTX build failed: {err}"),
                )
            })?;
            response.artifacts.push(GeneratedArtifact {
                kind: ArtifactKind::Pptx,
                bytes: pptx_bytes,
                best_effort: false,
            });
            response.target_mode = Some("omml".into());
            response.omml = Some(omml.clone());
            response.mathml = Some(math.to_xml());
            response.latex = Some(math.to_latex());
            Ok(omml)
        }
        "omml" => {
            if let Some(reason) = crate::omml::check_omml_unsupported(&math) {
                return Err(ServiceError::new(
                    ServiceErrorKind::Unsupported,
                    format!("{reason} is not supported in OMML"),
                ));
            }
            mathml_to_omml_xml(&math)
        }
        "mathml" => Ok(math.to_xml()),
        "latex" => Ok(math.to_latex()),
        "emf" | "emf_base64" => render_emf(&math, req.font_pt).map(|pic| {
            response.width_pt = Some(pic.width_pt);
            response.height_pt = Some(pic.height_pt);
            response.depth_pt = Some(pic.depth_pt);
            base64_encode(&pic.emf)
        }),
        "png" | "png_base64" => render_preview(&math, req.font_pt).map(|pic| {
            response.width_pt = Some(pic.width_pt);
            response.height_pt = Some(pic.height_pt);
            response.depth_pt = Some(pic.depth_pt);
            base64_encode(&pic.png)
        }),
        "svg" => render_svg(&math, req.font_pt).map(|pic| {
            response.width_pt = Some(pic.width_pt);
            response.height_pt = Some(pic.height_pt);
            response.depth_pt = Some(pic.depth_pt);
            pic.svg
        }),
        other => {
            return Err(ServiceError::new(
                ServiceErrorKind::InvalidInput,
                format!("unknown target format '{other}'"),
            ))
        }
    }
    .map_err(|err| {
        ServiceError::new(
            ServiceErrorKind::Execution,
            format!("conversion failed: {err}"),
        )
    })?;
    Ok(response)
}
