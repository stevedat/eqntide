//! Built-in Model Context Protocol (MCP) JSON-RPC 2.0 server over stdio (`eqntide-cli --mcp`).
//!
//! Designed to pair directly with `nidooffice mcp` for AI-native scientific document and
//! slide workflows: NidoOffice handles layout/tables/charts/redlines/slides while EqnTide
//! handles high-precision OMML, MathType OLE, delimited LaTeX parsing, equation search,
//! NidoOffice Smart Hybrid conversion, and STIX Two Math SVG/PNG/EMF rendering.

use std::borrow::Cow;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use eqntide::docx::{
    collect_docx_files_recursive, convert_nidooffice_hybrid_with_diagnostics,
    convert_to_omml_with_diagnostics, convert_with_diagnostics, extract_docx_equations,
    mathml_to_alt_text, nidooffice_mathtype_reason, parse_latex_in_docx, EmbedMode, ExtractOptions,
    NidoOfficeOptions, Options, ParseLatexOptions, PreviewFormat, ToOmmlOptions,
};
use eqntide::service::{convert_snippet, decode_input_to_mathml, ConvertSnippetRequest};
use eqntide::{
    base64_decode, mend_latex_for_preview, normalize_and_verify_latex, render_emf, render_preview,
    render_svg,
};
use serde_json::{json, Value};

use super::vision::{
    detect_image_mime, ocr_equation_from_bytes, ocr_equation_from_file, VisionConfig,
};

const SUPPORTED_PROTOCOLS: &[&str] = &["2025-03-26", "2024-11-05"];

/// Run the MCP server reading JSON-RPC 2.0 lines from `reader` and writing responses to `writer`.
pub(super) fn run_mcp_stdio(reader: &mut dyn BufRead, writer: &mut dyn Write) -> i32 {
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return 0,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let parsed: Value = match serde_json::from_str(trimmed) {
                    Ok(v) => v,
                    Err(err) => {
                        let resp =
                            json_rpc_error(Value::Null, -32700, format!("Parse error: {err}"));
                        if write_json_line(writer, &resp).is_err() {
                            return 1;
                        }
                        continue;
                    }
                };
                if let Some(response) = handle_json_rpc_message(&parsed) {
                    if write_json_line(writer, &response).is_err() {
                        return 1;
                    }
                }
            }
            Err(_) => return 1,
        }
    }
}

fn write_json_line(writer: &mut dyn Write, value: &Value) -> std::io::Result<()> {
    let encoded = serde_json::to_string(value).map_err(std::io::Error::other)?;
    writeln!(writer, "{encoded}")?;
    writer.flush()
}

fn json_rpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn json_rpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        }
    })
}

fn handle_json_rpc_message(msg: &Value) -> Option<Value> {
    let method = msg.get("method").and_then(Value::as_str);
    let id = msg.get("id").cloned();

    // JSON-RPC notifications have no `id` and expect no reply.
    let req_id = id?;

    let Some(method) = method else {
        return Some(json_rpc_error(
            req_id,
            -32600,
            "Invalid Request: missing method",
        ));
    };

    match method {
        "initialize" => {
            let requested = msg
                .pointer("/params/protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("2024-11-05");
            let protocol = if SUPPORTED_PROTOCOLS.contains(&requested) {
                requested
            } else {
                SUPPORTED_PROTOCOLS[0]
            };
            Some(json_rpc_result(
                req_id,
                json!({
                    "protocolVersion": protocol,
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": "eqntide",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "instructions": "EqnTide math engine MCP server paired with NidoOffice. Use convert_docx (profile='nidooffice') or parse_latex_docx to embed NidoOffice-safe OMML/MathType equations into .docx files, extract_equations/search_equations to inspect or search equations including binary MathType OLEs, audit_docx_equations to check NidoOffice compatibility, and convert_equation/render_equation for single formulas."
                }),
            ))
        }
        "ping" => Some(json_rpc_result(req_id, json!({}))),
        "tools/list" => Some(json_rpc_result(
            req_id,
            json!({ "tools": tool_definitions() }),
        )),
        "tools/call" => {
            let name = msg
                .pointer("/params/name")
                .and_then(Value::as_str)
                .unwrap_or("");
            let args = msg
                .pointer("/params/arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match call_tool(name, &args) {
                Ok(payload) => {
                    let text = serde_json::to_string_pretty(&payload).unwrap_or_default();
                    Some(json_rpc_result(
                        req_id,
                        json!({
                            "content": [{ "type": "text", "text": text }],
                            "isError": false,
                        }),
                    ))
                }
                Err(err_msg) => Some(json_rpc_result(
                    req_id,
                    json!({
                        "content": [{ "type": "text", "text": err_msg }],
                        "isError": true,
                    }),
                )),
            }
        }
        other => Some(json_rpc_error(
            req_id,
            -32601,
            format!("Method not found: {other}"),
        )),
    }
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "convert_docx",
            "description": "Convert equations in a .docx file between OMML, Modern MathType, and NidoOffice Smart Hybrid mode (editable OMML for standard math, crisp MathType EMF/PNG for complex constructs, unwrapping hidden AlternateContent). Optionally parses $...$/$$...$$ LaTeX in text runs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "input_path": { "type": "string", "description": "Absolute path to source .docx file" },
                    "output_path": { "type": "string", "description": "Optional output .docx path (defaults to <stem>_<target>.docx)" },
                    "target": { "type": "string", "enum": ["nidooffice", "omml", "mathtype"], "default": "nidooffice" },
                    "parse_latex": { "type": "boolean", "description": "Also convert $...$/$$...$$/\\(...\\)/\\[...\\] LaTeX spans in paragraphs (default: true for nidooffice, false otherwise)" },
                    "preview": { "type": "string", "enum": ["emf", "png"], "default": "emf" },
                    "font_pt": { "type": "number", "description": "Optional fixed font size in pt (4..72); omit for contextual Auto sizing" },
                    "math_font": { "type": "string", "description": "Optional OMML math font (default: Cambria Math)" }
                },
                "required": ["input_path"]
            }
        },
        {
            "name": "parse_latex_docx",
            "description": "Convert delimited LaTeX ($...$, $$...$$, \\(...\\), \\[...\\]) inside plain paragraphs of a .docx (e.g. produced by nidooffice create from Markdown) into native editable OMML or NidoOffice Smart Hybrid equations.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "input_path": { "type": "string", "description": "Absolute path to source .docx file" },
                    "output_path": { "type": "string", "description": "Optional output .docx path (defaults to modifying in place if omitted)" },
                    "hybrid": { "type": "boolean", "default": true, "description": "When true (default), runs NidoOffice Smart Hybrid so complex constructs become crisp MathType EMF/PNG while standard equations stay editable OMML." },
                    "preview": { "type": "string", "enum": ["emf", "png"], "default": "emf" },
                    "math_font": { "type": "string", "description": "Optional OMML math font (default: Cambria Math)" },
                    "font_pt": { "type": "number", "description": "Optional fixed font size in pt" }
                },
                "required": ["input_path"]
            }
        },
        {
            "name": "extract_equations",
            "description": "Extract every equation from a .docx in document order (OMML, MathType OLE Equation.DSMT4/Equation.3, WMF/EMF metafiles, AlternateContent, and optionally delimited LaTeX) with block index matching `nidooffice docs read`, decoded LaTeX, MathML, and NidoOffice compatibility recommendation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "input_path": { "type": "string", "description": "Absolute path to .docx file" },
                    "include_delimited_latex": { "type": "boolean", "default": true }
                },
                "required": ["input_path"]
            }
        },
        {
            "name": "search_equations",
            "description": "Search equations across a .docx file or entire directory recursively by LaTeX substring (including binary MathType OLE equations that normal Ctrl+F cannot find).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute path to a .docx file or folder" },
                    "query": { "type": "string", "description": "Case-insensitive LaTeX substring to match" },
                    "include_delimited_latex": { "type": "boolean", "default": true }
                },
                "required": ["path", "query"]
            }
        },
        {
            "name": "audit_docx_equations",
            "description": "Audit a .docx for NidoOffice math compatibility: reports hidden <mc:AlternateContent> equations, complex OMML constructs, legacy OLE objects, decode errors, and emits ready-to-apply `nidooffice docs apply` add_comment ops for problematic blocks.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "input_path": { "type": "string", "description": "Absolute path to .docx file" },
                    "include_delimited_latex": { "type": "boolean", "default": true }
                },
                "required": ["input_path"]
            }
        },
        {
            "name": "convert_equation",
            "description": "Convert a single equation between latex, mathml, omml, mathtype, flat_opc_omml, flat_opc_mathtype, svg, png_base64, and emf_base64, returning exact metrics and NidoOffice recommendation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "data": { "type": "string", "description": "Input equation string (LaTeX, MathML, OMML, Flat OPC, or base64 OLE/EMF/WMF)" },
                    "from": { "type": "string", "default": "auto" },
                    "to": { "type": "string", "enum": ["latex", "mathml", "omml", "mathtype", "flat_opc_omml", "flat_opc_mathtype", "svg", "png_base64", "emf_base64"], "default": "omml" },
                    "font_pt": { "type": "number", "default": 12.0 }
                },
                "required": ["data"]
            }
        },
        {
            "name": "render_equation",
            "description": "Render any LaTeX/MathML/OMML equation directly to an SVG, PNG (288 DPI), or EMF file on disk (ready for `nidooffice docs apply insert_picture`, slides, or NidoCut).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "data": { "type": "string", "description": "Input equation (LaTeX, MathML, or OMML)" },
                    "from": { "type": "string", "default": "auto" },
                    "output_path": { "type": "string", "description": "Absolute file path ending in .svg, .png, or .emf" },
                    "format": { "type": "string", "enum": ["svg", "png", "emf"], "description": "Optional format override; defaults to output_path extension" },
                    "font_pt": { "type": "number", "default": 18.0 }
                },
                "required": ["data", "output_path"]
            }
        },
        {
            "name": "verify_equation",
            "description": "Clean AI/OCR LaTeX (strips markdown fences, outer delimiters, \\tag, normalizes align/gather environments), verify strictly with EqnTide, and return canonical LaTeX, MathML, OMML, spoken accessibility alt-text, and NidoOffice compatibility recommendation. On parse error, returns a mended preview hint.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "latex": { "type": "string", "description": "Raw or AI-generated LaTeX equation string" }
                },
                "required": ["latex"]
            }
        },
        {
            "name": "ocr_equation",
            "description": "Transcribe an equation image (PNG/JPEG/WebP file path or base64) via a local/OpenAI-compatible Vision endpoint (Ollama, LM Studio, llama-server, etc.) and automatically verify & retry through EqnTide's LaTeX parser, returning verified LaTeX, OMML, MathML, alt-text, and NidoOffice recommendation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "image_path": { "type": "string", "description": "Absolute path to PNG/JPEG/WebP equation image" },
                    "image_base64": { "type": "string", "description": "Alternative base64-encoded image bytes" },
                    "vision_url": { "type": "string", "description": "Optional OpenAI-compatible Vision endpoint URL (defaults to $EQNTIDE_VISION_URL or http://127.0.0.1:11434/v1/chat/completions)" },
                    "vision_model": { "type": "string", "description": "Optional Vision model name (defaults to $EQNTIDE_VISION_MODEL or qwen2.5vl:7b)" },
                    "api_key": { "type": "string", "description": "Optional Bearer API key (defaults to $EQNTIDE_VISION_API_KEY)" }
                }
            }
        }
    ])
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("missing required string argument '{key}'"))
}

fn parse_preview(args: &Value) -> Result<PreviewFormat, String> {
    match args.get("preview").and_then(Value::as_str).unwrap_or("emf") {
        "emf" => Ok(PreviewFormat::Emf),
        "png" => Ok(PreviewFormat::Png),
        other => Err(format!(
            "unsupported preview format '{other}' (expected emf or png)"
        )),
    }
}

fn parse_opt_font_pt(args: &Value) -> Result<Option<f32>, String> {
    let Some(val) = args.get("font_pt").and_then(Value::as_f64) else {
        return Ok(None);
    };
    let pt = val as f32;
    if !pt.is_finite() || !(4.0..=72.0).contains(&pt) {
        return Err("font_pt must be between 4.0 and 72.0".into());
    }
    Ok(Some(pt))
}

fn ensure_docx_path(path: &Path, label: &str) -> Result<(), String> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("docx"))
    {
        return Err(format!(
            "{label} must have a .docx extension: {}",
            path.display()
        ));
    }
    Ok(())
}

fn call_tool(name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "convert_docx" => tool_convert_docx(args),
        "parse_latex_docx" => tool_parse_latex_docx(args),
        "extract_equations" => tool_extract_equations(args),
        "search_equations" => tool_search_equations(args),
        "audit_docx_equations" => tool_audit_docx_equations(args),
        "convert_equation" => tool_convert_equation(args),
        "render_equation" => tool_render_equation(args),
        "verify_equation" => tool_verify_equation(args),
        "ocr_equation" => tool_ocr_equation(args),
        other => Err(format!("unknown tool '{other}'")),
    }
}

fn tool_convert_docx(args: &Value) -> Result<Value, String> {
    let input_str = req_str(args, "input_path")?;
    let input = PathBuf::from(input_str);
    ensure_docx_path(&input, "input_path")?;
    if !input.is_file() {
        return Err(format!("input file not found: {}", input.display()));
    }
    let target = args
        .get("target")
        .and_then(Value::as_str)
        .unwrap_or("nidooffice");
    let output = match args.get("output_path").and_then(Value::as_str) {
        Some(out) if !out.trim().is_empty() => PathBuf::from(out),
        _ => {
            let stem = input
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "output".into());
            input.with_file_name(format!("{stem}_{target}.docx"))
        }
    };
    ensure_docx_path(&output, "output_path")?;
    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("failed creating output dir: {err}"))?;
    }

    let preview = parse_preview(args)?;
    let font_pt = parse_opt_font_pt(args)?;
    let math_font = args
        .get("math_font")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| Some("Cambria Math".into()));

    match target {
        "nidooffice" | "hybrid" => {
            let parse_latex = args
                .get("parse_latex")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let opts = NidoOfficeOptions {
                preview,
                font_pt,
                math_font,
                parse_latex,
            };
            let (summary, diagnostics) =
                convert_nidooffice_hybrid_with_diagnostics(&input, &output, &opts, None)
                    .map_err(|err| err.to_string())?;
            Ok(json!({
                "status": if summary.errors == 0 { "ok" } else { "partial" },
                "target": "nidooffice",
                "output_path": output.display().to_string(),
                "summary": summary,
                "diagnostics": diagnostics,
            }))
        }
        "omml" => {
            let parse_latex = args
                .get("parse_latex")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let (summary, diagnostics) = if parse_latex {
                let bytes = std::fs::read(&input).map_err(|e| e.to_string())?;
                let (parsed_bytes, parse_sum, mut diags) =
                    eqntide::docx::parse_latex_in_docx_bytes(
                        &bytes,
                        &ParseLatexOptions {
                            math_font: math_font.clone(),
                            font_pt,
                        },
                        None,
                    )
                    .map_err(|e| e.to_string())?;
                let (out_bytes, mut omml_sum, omml_diags) =
                    eqntide::docx::convert_bytes_to_omml_with_diagnostics(
                        &parsed_bytes,
                        &ToOmmlOptions { math_font, font_pt },
                        None,
                    )
                    .map_err(|e| e.to_string())?;
                std::fs::write(&output, out_bytes).map_err(|e| e.to_string())?;
                omml_sum.found += parse_sum.found;
                omml_sum.converted += parse_sum.converted;
                omml_sum.errors += parse_sum.errors;
                diags.extend(omml_diags);
                (omml_sum, diags)
            } else {
                convert_to_omml_with_diagnostics(
                    &input,
                    &output,
                    &ToOmmlOptions { math_font, font_pt },
                    None,
                )
                .map_err(|e| e.to_string())?
            };
            Ok(json!({
                "status": if summary.errors == 0 { "ok" } else { "partial" },
                "target": "omml",
                "output_path": output.display().to_string(),
                "found": summary.found,
                "converted": summary.converted,
                "skipped": summary.skipped,
                "errors": summary.errors,
                "diagnostics": diagnostics,
            }))
        }
        "mathtype" => {
            let parse_latex = args
                .get("parse_latex")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let opts = Options {
                mode: EmbedMode::Preview,
                font_pt,
                preview,
                retypeset_modern: true,
            };
            let (summary, diagnostics) = if parse_latex {
                let bytes = std::fs::read(&input).map_err(|e| e.to_string())?;
                let (parsed_bytes, parse_sum, mut diags) =
                    eqntide::docx::parse_latex_in_docx_bytes(
                        &bytes,
                        &ParseLatexOptions { math_font, font_pt },
                        None,
                    )
                    .map_err(|e| e.to_string())?;
                let (out_bytes, mut mt_sum, mt_diags) =
                    eqntide::docx::convert_bytes_with_diagnostics(&parsed_bytes, &opts, None)
                        .map_err(|e| e.to_string())?;
                std::fs::write(&output, out_bytes).map_err(|e| e.to_string())?;
                mt_sum.errors += parse_sum.errors;
                diags.extend(mt_diags);
                (mt_sum, diags)
            } else {
                convert_with_diagnostics(&input, &output, &opts, None).map_err(|e| e.to_string())?
            };
            Ok(json!({
                "status": if summary.errors == 0 { "ok" } else { "partial" },
                "target": "mathtype",
                "output_path": output.display().to_string(),
                "found": summary.found,
                "converted": summary.converted,
                "skipped": summary.skipped,
                "errors": summary.errors,
                "diagnostics": diagnostics,
            }))
        }
        other => Err(format!(
            "unsupported target '{other}' (expected nidooffice, omml, or mathtype)"
        )),
    }
}

fn tool_parse_latex_docx(args: &Value) -> Result<Value, String> {
    let input = PathBuf::from(req_str(args, "input_path")?);
    ensure_docx_path(&input, "input_path")?;
    if !input.is_file() {
        return Err(format!("input file not found: {}", input.display()));
    }
    let output = args
        .get("output_path")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| input.clone());
    ensure_docx_path(&output, "output_path")?;
    let hybrid = args.get("hybrid").and_then(Value::as_bool).unwrap_or(true);
    let preview = parse_preview(args)?;
    let font_pt = parse_opt_font_pt(args)?;
    let math_font = args
        .get("math_font")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| Some("Cambria Math".into()));

    if hybrid {
        let (summary, diagnostics) = convert_nidooffice_hybrid_with_diagnostics(
            &input,
            &output,
            &NidoOfficeOptions {
                preview,
                font_pt,
                math_font,
                parse_latex: true,
            },
            None,
        )
        .map_err(|e| e.to_string())?;
        Ok(json!({
            "status": if summary.errors == 0 { "ok" } else { "partial" },
            "mode": "nidooffice_hybrid",
            "output_path": output.display().to_string(),
            "summary": summary,
            "diagnostics": diagnostics,
        }))
    } else {
        let (summary, diagnostics) = parse_latex_in_docx(
            &input,
            &output,
            &ParseLatexOptions { math_font, font_pt },
            None,
        )
        .map_err(|e| e.to_string())?;
        Ok(json!({
            "status": if summary.errors == 0 { "ok" } else { "partial" },
            "mode": "omml_only",
            "output_path": output.display().to_string(),
            "found": summary.found,
            "converted": summary.converted,
            "errors": summary.errors,
            "diagnostics": diagnostics,
        }))
    }
}

fn tool_extract_equations(args: &Value) -> Result<Value, String> {
    let input = PathBuf::from(req_str(args, "input_path")?);
    ensure_docx_path(&input, "input_path")?;
    let include_delimited_latex = args
        .get("include_delimited_latex")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let equations = extract_docx_equations(
        &input,
        &ExtractOptions {
            include_delimited_latex,
        },
    )
    .map_err(|e| e.to_string())?;
    Ok(json!({
        "file": input.display().to_string(),
        "count": equations.len(),
        "equations": equations,
    }))
}

fn tool_search_equations(args: &Value) -> Result<Value, String> {
    let path = PathBuf::from(req_str(args, "path")?);
    let query = req_str(args, "query")?;
    let include_delimited_latex = args
        .get("include_delimited_latex")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let files = if path.is_file() {
        vec![path]
    } else if path.is_dir() {
        let mut found = Vec::new();
        collect_docx_files_recursive(&path, None, &mut found).map_err(|e| e.to_string())?;
        found
    } else {
        return Err(format!("path not found: {}", path.display()));
    };

    let mut matches = Vec::new();
    for file in &files {
        let Ok(equations) = extract_docx_equations(
            file,
            &ExtractOptions {
                include_delimited_latex,
            },
        ) else {
            continue;
        };
        for eq in equations {
            if eq
                .latex
                .as_deref()
                .is_some_and(|tex| super::dispatch::latex_matches_query(tex, query))
            {
                matches.push(json!({
                    "file": file.display().to_string(),
                    "index": eq.index,
                    "part": eq.part,
                    "paragraph_index": eq.paragraph_index,
                    "source_kind": eq.source_kind,
                    "latex": eq.latex,
                }));
            }
        }
    }

    Ok(json!({
        "query": query,
        "files_scanned": files.len(),
        "match_count": matches.len(),
        "matches": matches,
    }))
}

fn tool_audit_docx_equations(args: &Value) -> Result<Value, String> {
    let input = PathBuf::from(req_str(args, "input_path")?);
    ensure_docx_path(&input, "input_path")?;
    let include_delimited_latex = args
        .get("include_delimited_latex")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let equations = extract_docx_equations(
        &input,
        &ExtractOptions {
            include_delimited_latex,
        },
    )
    .map_err(|e| e.to_string())?;

    let mut hidden_alternate_content = 0usize;
    let mut complex_omml_recommended_mathtype = 0usize;
    let mut unparsed_delimited_latex = 0usize;
    let mut decode_errors = 0usize;
    let mut nidooffice_comment_ops = Vec::new();

    for eq in &equations {
        if eq.hidden_in_nidooffice {
            hidden_alternate_content += 1;
            if let Some(block_idx) = eq.paragraph_index {
                nidooffice_comment_ops.push(json!({
                    "op": "add_comment",
                    "blockIndex": block_idx,
                    "author": "EqnTide QA",
                    "comment": format!(
                        "Equation #{} is wrapped in <mc:AlternateContent>, which NidoOffice skips. Run `eqntide-cli --profile nidooffice` to unwrap it.",
                        eq.index
                    ),
                }));
            }
        }
        if eq.source_kind == "omml" && eq.nidooffice_recommended == "mathtype" {
            complex_omml_recommended_mathtype += 1;
        }
        if eq.source_kind == "delimited_latex" {
            unparsed_delimited_latex += 1;
        }
        if let Some(err) = &eq.error {
            decode_errors += 1;
            if let Some(block_idx) = eq.paragraph_index {
                nidooffice_comment_ops.push(json!({
                    "op": "add_comment",
                    "blockIndex": block_idx,
                    "author": "EqnTide QA",
                    "comment": format!("Equation #{} failed to decode: {err}", eq.index),
                }));
            }
        }
    }

    let nidooffice_ready = hidden_alternate_content == 0
        && unparsed_delimited_latex == 0
        && decode_errors == 0
        && complex_omml_recommended_mathtype == 0;

    Ok(json!({
        "file": input.display().to_string(),
        "total_equations": equations.len(),
        "nidooffice_ready": nidooffice_ready,
        "issues": {
            "hidden_alternate_content": hidden_alternate_content,
            "complex_omml_recommended_mathtype": complex_omml_recommended_mathtype,
            "unparsed_delimited_latex": unparsed_delimited_latex,
            "decode_errors": decode_errors,
        },
        "suggested_nidooffice_comment_ops": nidooffice_comment_ops,
        "equations": equations,
    }))
}

fn resolve_mcp_input_format<'a>(data: &str, from: &'a str) -> &'a str {
    if from == "auto" && !data.trim_start().starts_with('<') {
        "latex"
    } else {
        from
    }
}

fn tool_convert_equation(args: &Value) -> Result<Value, String> {
    let data = req_str(args, "data")?;
    let from = resolve_mcp_input_format(
        data,
        args.get("from").and_then(Value::as_str).unwrap_or("auto"),
    );
    let to = args.get("to").and_then(Value::as_str).unwrap_or("omml");
    let font_pt = args.get("font_pt").and_then(Value::as_f64).unwrap_or(12.0) as f32;

    let math = decode_input_to_mathml(data, from).map_err(|e| e.to_string())?;
    let nido_reason = nidooffice_mathtype_reason(&math);
    let resp = convert_snippet(&ConvertSnippetRequest {
        data: Cow::Borrowed(data),
        from: from.into(),
        to: to.into(),
        font_pt,
    })
    .map_err(|e| e.to_string())?;

    Ok(json!({
        "result": resp.result,
        "latex": resp.latex.unwrap_or_else(|| math.to_latex()),
        "mathml": resp.mathml.unwrap_or_else(|| math.to_xml()),
        "alt_text": mathml_to_alt_text(&math),
        "width_pt": resp.width_pt,
        "height_pt": resp.height_pt,
        "depth_pt": resp.depth_pt,
        "nidooffice_recommended": if nido_reason.is_some() { "mathtype" } else { "omml" },
        "nidooffice_reason": nido_reason,
    }))
}

fn tool_verify_equation(args: &Value) -> Result<Value, String> {
    let raw = req_str(args, "latex")?;
    match normalize_and_verify_latex(raw) {
        Ok(verified) => Ok(json!({
            "valid": true,
            "verified": verified,
        })),
        Err(error) => {
            let mended = mend_latex_for_preview(raw).into_owned();
            Ok(json!({
                "valid": false,
                "error": error,
                "mended_preview": mended,
            }))
        }
    }
}

fn tool_ocr_equation(args: &Value) -> Result<Value, String> {
    let cfg = VisionConfig::resolve(
        args.get("vision_url").and_then(Value::as_str),
        args.get("vision_model").and_then(Value::as_str),
        args.get("api_key").and_then(Value::as_str),
    );
    let result = if let Some(path) = args
        .get("image_path")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        ocr_equation_from_file(Path::new(path), &cfg)?
    } else if let Some(b64) = args
        .get("image_base64")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        let cleaned = b64
            .split_once("base64,")
            .map(|(_, rest)| rest)
            .unwrap_or(b64)
            .trim();
        let bytes =
            base64_decode(cleaned).ok_or_else(|| "image_base64 is not valid base64".to_owned())?;
        let mime = detect_image_mime(&bytes, None)?;
        ocr_equation_from_bytes(&bytes, mime, &cfg)?
    } else {
        return Err("provide either 'image_path' or 'image_base64'".into());
    };
    serde_json::to_value(result).map_err(|e| e.to_string())
}

fn tool_render_equation(args: &Value) -> Result<Value, String> {
    let data = req_str(args, "data")?;
    let from = resolve_mcp_input_format(
        data,
        args.get("from").and_then(Value::as_str).unwrap_or("auto"),
    );
    let output = PathBuf::from(req_str(args, "output_path")?);
    let font_pt = args.get("font_pt").and_then(Value::as_f64).unwrap_or(18.0) as f32;
    if !font_pt.is_finite() || !(4.0..=144.0).contains(&font_pt) {
        return Err("font_pt must be between 4.0 and 144.0".into());
    }
    let fmt = args
        .get("format")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .or_else(|| {
            output
                .extension()
                .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        })
        .unwrap_or_else(|| "png".into());

    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("failed creating output dir: {e}"))?;
    }

    let math = decode_input_to_mathml(data, from).map_err(|e| e.to_string())?;
    match fmt.as_str() {
        "svg" => {
            let rendered = render_svg(&math, font_pt).map_err(|e| e.to_string())?;
            std::fs::write(&output, rendered.svg.as_bytes()).map_err(|e| e.to_string())?;
            Ok(json!({
                "output_path": output.display().to_string(),
                "format": "svg",
                "bytes": rendered.svg.len(),
                "width_pt": rendered.width_pt,
                "height_pt": rendered.height_pt,
                "depth_pt": rendered.depth_pt,
                "latex": math.to_latex(),
            }))
        }
        "png" => {
            let rendered = render_preview(&math, font_pt).map_err(|e| e.to_string())?;
            std::fs::write(&output, &rendered.png).map_err(|e| e.to_string())?;
            Ok(json!({
                "output_path": output.display().to_string(),
                "format": "png",
                "bytes": rendered.png.len(),
                "width_pt": rendered.width_pt,
                "height_pt": rendered.height_pt,
                "depth_pt": rendered.depth_pt,
                "latex": math.to_latex(),
            }))
        }
        "emf" => {
            let rendered = render_emf(&math, font_pt).map_err(|e| e.to_string())?;
            std::fs::write(&output, &rendered.emf).map_err(|e| e.to_string())?;
            Ok(json!({
                "output_path": output.display().to_string(),
                "format": "emf",
                "bytes": rendered.emf.len(),
                "width_pt": rendered.width_pt,
                "height_pt": rendered.height_pt,
                "depth_pt": rendered.depth_pt,
                "latex": math.to_latex(),
            }))
        }
        other => Err(format!(
            "unsupported render format '{other}' (expected svg, png, or emf)"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn roundtrip_mcp(messages: &[Value]) -> Vec<Value> {
        let mut input = String::new();
        for msg in messages {
            input.push_str(&serde_json::to_string(msg).unwrap());
            input.push('\n');
        }
        let mut reader = Cursor::new(input.into_bytes());
        let mut out = Vec::new();
        assert_eq!(run_mcp_stdio(&mut reader, &mut out), 0);
        String::from_utf8(out)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn mcp_initialize_list_and_convert_render_audit_tools() {
        let dir = tempfile::tempdir().unwrap();
        let src_docx = dir.path().join("sample.docx");
        let out_docx = dir.path().join("sample_nido.docx");
        let out_svg = dir.path().join("eq.svg");
        let out_png = dir.path().join("eq.png");

        let pkg_bytes = eqntide::docx::test_support::source_package(
            r#"<w:r><w:t>Test $x^2 + 1$ and $A \xrightarrow{f} B$</w:t></w:r>"#,
        );
        std::fs::write(&src_docx, pkg_bytes).unwrap();

        let replies = roundtrip_mcp(&[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {
                "name": "convert_equation",
                "arguments": {"data": r"\frac{a+b}{c}", "from": "latex", "to": "svg", "font_pt": 14.0}
            }}),
            json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {
                "name": "render_equation",
                "arguments": {"data": r"\int_0^1 x^2\,dx", "output_path": out_svg.display().to_string()}
            }}),
            json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {
                "name": "render_equation",
                "arguments": {"data": r"\int_0^1 x^2\,dx", "output_path": out_png.display().to_string()}
            }}),
            json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {
                "name": "convert_docx",
                "arguments": {"input_path": src_docx.display().to_string(), "output_path": out_docx.display().to_string(), "target": "nidooffice"}
            }}),
            json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {
                "name": "audit_docx_equations",
                "arguments": {"input_path": out_docx.display().to_string()}
            }}),
            json!({"jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": {
                "name": "search_equations",
                "arguments": {"path": dir.path().display().to_string(), "query": "x^2"}
            }}),
            json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": {
                "name": "verify_equation",
                "arguments": {"latex": "```latex\n$$A^T x = b$$\n```"}
            }}),
        ]);

        assert_eq!(replies.len(), 9);
        assert_eq!(replies[0]["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(replies[1]["result"]["tools"].as_array().unwrap().len(), 9);

        let conv_text = replies[2]["result"]["content"][0]["text"].as_str().unwrap();
        let conv_json: Value = serde_json::from_str(conv_text).unwrap();
        assert!(conv_json["result"].as_str().unwrap().contains("<svg"));
        assert_eq!(conv_json["nidooffice_recommended"], "omml");
        assert!(conv_json["alt_text"].as_str().unwrap().contains("over"));

        assert!(out_svg.is_file() && std::fs::metadata(&out_svg).unwrap().len() > 100);
        assert!(out_png.is_file() && std::fs::metadata(&out_png).unwrap().len() > 100);

        let audit_text = replies[6]["result"]["content"][0]["text"].as_str().unwrap();
        let audit_json: Value = serde_json::from_str(audit_text).unwrap();
        assert_eq!(audit_json["nidooffice_ready"], true);
        assert_eq!(audit_json["total_equations"], 2);

        let search_text = replies[7]["result"]["content"][0]["text"].as_str().unwrap();
        let search_json: Value = serde_json::from_str(search_text).unwrap();
        assert!(search_json["match_count"].as_u64().unwrap() >= 1);

        let verify_text = replies[8]["result"]["content"][0]["text"].as_str().unwrap();
        let verify_json: Value = serde_json::from_str(verify_text).unwrap();
        assert_eq!(verify_json["valid"], true);
        assert!(verify_json["verified"]["alt_text"]
            .as_str()
            .unwrap()
            .contains("A transpose"));
    }
}
