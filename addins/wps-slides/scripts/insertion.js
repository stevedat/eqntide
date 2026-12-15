// wps-slides: insertion responsibilities.

function addPictureShape(slide, path, left, top, width, height) {
  return slide.Shapes.AddPicture(path, false, true, left, top, width, height);
}

/** Insert a floating picture: emf_path first, png_path as automatic fallback. */
function insertPictureEquation(waitData, slide, left, top) {
  var expectedWidth = typeof waitData.width_pt === "number" && isFinite(waitData.width_pt) && waitData.width_pt > 0 ? waitData.width_pt : null;
  var expectedHeight = typeof waitData.height_pt === "number" && isFinite(waitData.height_pt) && waitData.height_pt > 0 ? waitData.height_pt : null;
  var width = expectedWidth !== null ? expectedWidth : -1;
  var height = expectedHeight !== null ? expectedHeight : -1;
  var candidates = [];
  if (waitData.emf_path && isAllowedBridgePreviewPath(waitData.emf_path)) {
    candidates.push(waitData.emf_path);
  }
  if (waitData.png_path && isAllowedBridgePreviewPath(waitData.png_path)) {
    candidates.push(waitData.png_path);
  }
  var shape = null;
  var lastError = "";
  for (var i = 0; i < candidates.length && !shape; i++) {
    var originalCount = Number(slide.Shapes.Count);
    try {
      shape = addPictureShape(slide, candidates[i], left, top, width, height);
      if (!shape || Number(slide.Shapes.Count) !== originalCount + 1 ||
          !shapeIsAt(slide, shape, originalCount + 1)) throw new Error("The host did not create a new picture.");
      if (expectedWidth !== null || expectedHeight !== null) {
        try { shape.LockAspectRatio = 0; } catch (_) {}
        try {
          if (expectedWidth !== null) shape.Width = expectedWidth;
          if (expectedHeight !== null) shape.Height = expectedHeight;
        } catch (_) {}
        try { shape.LockAspectRatio = -1; } catch (_) {}
      }
      if (!isFinite(shape.Width) || !isFinite(shape.Height) || shape.Width <= 0 || shape.Height <= 0 ||
          (expectedWidth !== null && Math.abs(shape.Width - expectedWidth) > 0.5) ||
          (expectedHeight !== null && Math.abs(shape.Height - expectedHeight) > 0.5)) {
        throw new Error("The replacement picture's dimensions could not be verified.");
      }
      if (!isFinite(shape.Left) || !isFinite(shape.Top) || Math.abs(shape.Left - left) > 0.5 || Math.abs(shape.Top - top) > 0.5) {
        throw new Error("The replacement picture's position could not be verified.");
      }
    } catch (error) {
      cleanPreparedSlideShapes(slide, originalCount);
      lastError = error && error.message ? error.message : String(error);
      shape = null;
      wpsLog("AddPicture failed for " + candidates[i] + ": " + lastError);
    }
  }
  if (!shape) {
    throw new Error(lastError || "No picture path returned by EqnTide.");
  }
  applyMeta(shape, {
    mode: "mathtype",
    mathml: waitData.mathml,
    latex: waitData.latex,
    fontPt: waitData.font_pt,
    depthPt: waitData.depth_pt
  });
  var alternative = "";
  try { alternative = String(shape.AlternativeText || ""); } catch (_) {}
  var markerAt = alternative.indexOf(META_MARKER);
  var metadata = markerAt >= 0 ? parseJsonSafe(alternative.slice(markerAt + META_MARKER.length)) : readMeta(shape);
  if (!metadata || metadata.mode !== "mathtype" || metadata.mathml !== (waitData.mathml || "") ||
      metadata.latex !== (waitData.latex || "")) throw new Error("The replacement's equation metadata could not be verified.");
  return shape;
}

function insertEquationResult(waitData, ctx) {
  var slide = ctx.slide;
  if (!slide) throw new Error("No active slide.");
  var left = ctx.left;
  var top = ctx.top;
  if (ctx.replaceShape) {
    try {
      if (typeof ctx.replaceShape.Left === "number" && isFinite(ctx.replaceShape.Left)) left = ctx.replaceShape.Left;
      if (typeof ctx.replaceShape.Top === "number" && isFinite(ctx.replaceShape.Top)) top = ctx.replaceShape.Top;
    } catch (_) {}
  }
  if (typeof left !== "number" || !isFinite(left) || typeof top !== "number" || !isFinite(top)) {
    var center = slideCenterCoords(240, 48);
    left = (typeof left === "number" && isFinite(left)) ? left : center.left;
    top = (typeof top === "number" && isFinite(top)) ? top : center.top;
  }
  var mode = waitData.target_mode || (waitData.pptx_path || waitData.omml ? "omml" : "mathtype");
  if (mode === "omml") {
    throw new Error("OMML insertion is not supported in WPS Slides.");
  }
  return { inline: false, shape: insertPictureEquation(waitData, slide, left, top) };
}

/** Apply a ready session result to the slide (insert, or replace the edited object). */
function HandleSessionResult(waitData, ctx) {
  if (!waitData || waitData.status !== "ready") return false;
  ctx = ctx || {};
  var ownedAction = typeof ctx.generation === "number";
  if (ownedAction && (!actionIsCurrent(ctx) || ctx.phase === "applying")) return false;
  if (ownedAction) ctx.phase = "applying";
  var applied = false;
  if (!ownedAction && !ctx.slide) ctx.slide = currentSlide();
  try {
    if (!waitData.target_mode) {
      waitData.target_mode = waitData.pptx_path || (waitData.omml && !waitData.emf_path) ? "omml" : "mathtype";
    }
    if (!waitData.latex && ctx.latex) waitData.latex = ctx.latex;
    if (!waitData.mathml && ctx.mathml) waitData.mathml = ctx.mathml;
    if (!isValidFontSizePt(waitData.font_pt)) {
      waitData.font_pt = isValidFontSizePt(ctx.fontPt) ? ctx.fontPt : DEFAULT_SLIDE_FONT_PT;
    }
    if (waitData.target_mode === "mathtype" && !waitData.emf_path && !waitData.png_path) {
      reportClientError({
        action_id: ctx.actionId,
        session_id: ctx.sessionId,
        operation: ctx.operation || "insert",
        stage: "handle_session_result",
        message: "EqnTide did not return an equation picture to insert.",
        context_preview: waitData.latex
      });
      if (!ctx.suppressAlert) alert("EqnTide did not return an equation picture to insert.");
      return false;
    }
    if (waitData.target_mode === "omml") {
      reportClientError({
        action_id: ctx.actionId,
        session_id: ctx.sessionId,
        operation: ctx.operation || "insert",
        stage: "handle_session_result",
        message: "OMML insertion is not supported in WPS Slides.",
        context_preview: waitData.latex
      });
      if (!ctx.suppressAlert) alert("OMML insertion is not supported in WPS Slides.");
      cleanupTempFiles([waitData.pptx_path]);
      return false;
    }
    var stage = withSlideMutation(ctx, function () {
      return insertEquationResult(waitData, ctx).shape;
    });
    var placed = { inline: false, shape: stage };
    ctx.placed = placed;
    if (placed.shape && ctx.selectPlaced !== false) {
      try { placed.shape.Select(); } catch (_) {}
    }
    if (typeof ctx.afterInsert === "function") {
      try { ctx.afterInsert(placed); } catch (refreshError) { wpsLog("Optional insertion refresh failed: " + refreshError); }
    }
    applied = true;
    if (ownedAction && ctx.sessionId) acknowledgeBridgeSession(ctx.sessionId);
    return true;
  } catch (error) {
    if (error.eqntideRecoveryRequired) ctx.recoveryRequired = true;
    if (error.eqntideSourceConflict || /Source conflict/.test(error.message)) ctx.sourceConflict = true;
    var errMsg = error && error.message ? error.message : String(error);
    ctx.errorMessage = errMsg;
    wpsLog("HandleSessionResult: " + errMsg);
    reportClientError({
      action_id: ctx.actionId,
      session_id: ctx.sessionId,
      operation: ctx.operation || "insert",
      stage: "dom_insert",
      message: errMsg,
      context_preview: waitData.latex
    });
    var opPrefix = ctx.operation === "edit" ? "Failed to edit EqnTide equation: " : "Failed to insert EqnTide equation: ";
    if (!ctx.suppressAlert) alert(opPrefix + errMsg);
    return false;
  } finally {
    cleanupTempFiles([waitData.emf_path, waitData.png_path, waitData.pptx_path]);
    if (ownedAction) finishOfficeAction(ctx, applied ? "applied" : "failed", false);
  }
}

// ---------------------------------------------------------------------------
// Bridge LaTeX analysis & chunked batch conversion
// ---------------------------------------------------------------------------


EqnTideModules.register("insertion", "mutation");
