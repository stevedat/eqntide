// wps-slides: metadata responsibilities.

function applyMeta(shape, meta) {
  var payload = {
    mode: meta.mode,
    mathml: meta.mathml || "",
    latex: meta.latex || "",
    font_pt: meta.fontPt,
    depth_pt: meta.depthPt
  };
  try {
    shape.AlternativeText = EQUATION_ALT_TEXT + "\n" + META_MARKER + JSON.stringify(payload);
  } catch (_) {}
  try {
    if (shape.Tags && typeof shape.Tags.Add === "function") {
      shape.Tags.Add("EQNTIDE_MODE", String(payload.mode));
      shape.Tags.Add("EQNTIDE_MATHML", payload.mathml);
      shape.Tags.Add("EQNTIDE_LATEX", payload.latex);
      if (typeof payload.font_pt === "number") shape.Tags.Add("EQNTIDE_FONT_PT", String(payload.font_pt));
      if (typeof payload.depth_pt === "number") shape.Tags.Add("EQNTIDE_DEPTH_PT", String(payload.depth_pt));
    }
  } catch (_) {}
  try { shape.Name = "EqnTide Equation"; } catch (_) {}
}

function readTag(shape, name) {
  try {
    if (shape.Tags && typeof shape.Tags.Item === "function") {
      var value = shape.Tags.Item(name);
      if (typeof value === "string" && value) return value;
    }
  } catch (_) {}
  return "";
}

/** Read round-trip metadata from Tags first, falling back to AlternativeText. */
function readMeta(shape) {
  if (!shape) return null;
  var mathml = readTag(shape, "EQNTIDE_MATHML");
  var latex = readTag(shape, "EQNTIDE_LATEX");
  var mode = readTag(shape, "EQNTIDE_MODE");
  var fontPt = parseFloat(readTag(shape, "EQNTIDE_FONT_PT"));
  var depthPt = parseFloat(readTag(shape, "EQNTIDE_DEPTH_PT"));
  var alt = "";
  try { alt = String(shape.AlternativeText || ""); } catch (_) {}
  var markerAt = alt.indexOf(META_MARKER);
  var jsonCandidate = "";
  if (markerAt !== -1) {
    jsonCandidate = alt.slice(markerAt + META_MARKER.length);
  } else if (alt.indexOf("EqnTide:") === 0 || alt.indexOf("EQNTIDE:") === 0) {
    jsonCandidate = alt.slice(8);
  }
  if (jsonCandidate && (!mathml || !latex || !mode || !isFinite(fontPt) || !isFinite(depthPt))) {
    var parsed = parseJsonSafe(jsonCandidate);
    if (parsed) {
      mathml = mathml || parsed.mathml || "";
      latex = latex || parsed.latex || "";
      mode = mode || parsed.mode || "";
      if (!isFinite(fontPt) && typeof parsed.font_pt === "number") fontPt = parsed.font_pt;
      if (!isFinite(depthPt) && typeof parsed.depth_pt === "number") depthPt = parsed.depth_pt;
    }
  }
  if (
    !mathml &&
    !latex &&
    alt.indexOf(EQUATION_ALT_TEXT) !== 0 &&
    alt.indexOf("EqnTide:") !== 0 &&
    alt.indexOf("EQNTIDE:") !== 0
  ) {
    return null;
  }
  return {
    mode: mode === "omml" ? "omml" : "mathtype",
    mathml: mathml,
    latex: latex,
    fontPt: isFinite(fontPt) ? fontPt : DEFAULT_SLIDE_FONT_PT,
    depthPt: isFinite(depthPt) ? depthPt : undefined
  };
}

function isAllowedBridgePreviewPath(path) {
  if (!path || typeof path !== "string") return false;
  if (path.indexOf("..") !== -1) return false;
  return /[\\/](?:previews|eqntide-previews-[^\\/]+)[\\/]eqntide_[^\\/]+\.(?:emf|png|pptx)$/i.test(path);
}

/** Best-effort removal of consumed bridge temp files (.emf/.png/.pptx). */
function cleanupTempFiles(paths) {
  for (var i = 0; i < paths.length; i++) {
    var path = paths[i];
    if (!isAllowedBridgePreviewPath(path)) continue;
    try {
      if (typeof wps !== "undefined" && wps && wps.FileSystem) {
        var fsys = wps.FileSystem;
        var names = ["RemoveFile", "DeleteFile", "Remove", "Unlink"];
        for (var j = 0; j < names.length; j++) {
          if (typeof fsys[names[j]] === "function") {
            fsys[names[j]](path);
            break;
          }
        }
      }
    } catch (_) {}
  }
}

// ---------------------------------------------------------------------------
// Ribbon wiring
// ---------------------------------------------------------------------------

/** Identify a single selected equation without exporting or copying the shape. */

EqnTideModules.register("metadata", "host");
