// wps-docs: document responsibilities.

function hasEquationInXml(xmlStr) {
  if (!xmlStr || typeof xmlStr !== "string") return false;
  var lower = xmlStr.toLowerCase();
  return (
    lower.indexOf("omath") !== -1 ||
    lower.indexOf("oleobject") !== -1 ||
    lower.indexOf("equation.") !== -1 ||
    lower.indexOf("mathtype") !== -1 ||
    lower.indexOf("w:object") !== -1 ||
    lower.indexOf("w:pict") !== -1 ||
    lower.indexOf("w:drawing") !== -1 ||
    lower.indexOf("imagedata") !== -1 ||
    lower.indexOf("bindata") !== -1 ||
    lower.indexOf("appsmfcc") !== -1
  );
}

function isBloatedFlatOpcPart(lowerPartName) {
  if (!lowerPartName) return false;
  if (
    lowerPartName === "/word/styles.xml" ||
    lowerPartName === "/word/styleswitheffects.xml" ||
    lowerPartName === "/word/numbering.xml" ||
    lowerPartName === "/word/fonttable.xml" ||
    lowerPartName === "/word/settings.xml" ||
    lowerPartName === "/word/websettings.xml"
  ) {
    return true;
  }
  return (
    lowerPartName.indexOf("/word/theme/") === 0 ||
    lowerPartName.indexOf("/docprops/") === 0 ||
    lowerPartName.indexOf("/customxml/") === 0
  );
}

function compactFlatOpcXml(xml) {
  if (!xml || typeof xml !== "string" || xml.length < 16384) return xml;
  var firstPart = xml.indexOf("<pkg:part ");
  if (firstPart === -1) return xml;
  var out = [xml.slice(0, firstPart)];
  var pos = firstPart;
  var tailPos = firstPart;
  while (pos !== -1) {
    var tagEnd = xml.indexOf(">", pos);
    if (tagEnd === -1) return xml;
    var partEnd;
    if (xml.charAt(tagEnd - 1) === "/") {
      partEnd = tagEnd + 1;
    } else {
      var closeIdx = xml.indexOf("</pkg:part>", tagEnd + 1);
      if (closeIdx === -1) return xml;
      partEnd = closeIdx + 11;
    }
    var header = xml.slice(pos, tagEnd + 1);
    var m = /(?:pkg:)?name=["']([^"']+)["']/i.exec(header);
    var partName = m ? m[1].toLowerCase() : "";
    if (partName && partName.charAt(0) !== "/") partName = "/" + partName;
    if (!isBloatedFlatOpcPart(partName)) {
      out.push(xml.slice(pos, partEnd));
    }
    tailPos = partEnd;
    pos = xml.indexOf("<pkg:part ", partEnd);
  }
  if (tailPos < xml.length) out.push(xml.slice(tailPos));
  return out.join("");
}

/** Visit a bounded neighborhood in document-ordered host collections. */
function visitBoundedEquationCollection(collection, start, end, positionOf, visit) {
  var count = collection ? Number(collection.Count) : 0;
  if (!isFinite(count) || count < 1) return 0;
  var bounded = typeof start === "number" && isFinite(start) &&
    typeof end === "number" && isFinite(end) && end >= start;
  var first = 1;
  var ordered = bounded;
  if (bounded && count > 16) {
    var low = 1;
    var high = count;
    while (low <= high) {
      var middle = (low + high) >> 1;
      var position = null;
      try { position = positionOf(collection.Item(middle)); } catch (_) {}
      if (typeof position !== "number" || !isFinite(position)) {
        ordered = false;
        break;
      }
      if (position < start) low = middle + 1;
      else high = middle - 1;
    }
    // Include the preceding object because a caret can be inside a field.
    if (ordered) first = Math.max(1, low - 1);
  }
  var accepted = 0;
  for (var index = first; index <= count; index++) {
    try {
      var item = collection.Item(index);
      var itemStart = null;
      try { itemStart = positionOf(item); } catch (_) {}
      if (ordered && typeof itemStart === "number" && isFinite(itemStart) && itemStart > end) break;
      if (visit(item)) accepted++;
    } catch (_) {}
  }
  return accepted;
}

function quickClassifyShape(shape) {
  if (!shape) return 0;
  try {
    if (shape.AlternativeText === "EqnTide equation") return 1;
  } catch (_) {}
  var st = 0;
  try {
    if (typeof shape.Type === "number") st = shape.Type;
  } catch (_) {}
  if (st === 1 || st === 2) {
    try {
      var progId = shape.OLEFormat && shape.OLEFormat.ProgID ? String(shape.OLEFormat.ProgID).toLowerCase() : "";
      if (progId) {
        return (progId.indexOf("equation.") === 0 || progId.indexOf("mathtype") === 0) ? 1 : -1;
      }
    } catch (_) {}
    return 0;
  }
  if (st === 3 || st === 4 || st === 0) return 0;
  return -1;
}

/**
 * Cancel any ongoing session wait requests to prevent hangs or race conditions.
 */
function getDocStart(doc) {
  if (!doc) return 0;
  try {
    var content = doc.Content;
    var start = content && content.Start;
    if (typeof start === "number" && isFinite(start) && start >= 0) return start;
  } catch (_) {}
  try {
    var full = doc.Range();
    var fullStart = full && full.Start;
    if (typeof fullStart === "number" && isFinite(fullStart) && fullStart >= 0) return fullStart;
  } catch (_) {}
  return 0;
}

function getDocEnd(doc) {
  if (!doc) return 0;
  try {
    var content = doc.Content;
    var end = content && content.End;
    if (typeof end === "number") return end;
  } catch (_) {}
  try {
    var full = doc.Range();
    var fullEnd = full && full.End;
    if (typeof fullEnd === "number") return fullEnd;
  } catch (_) {}
  return 0;
}

function trimTrailingBreaks(doc, start, end) {
  var trimmed = end;
  if (!doc || typeof start !== "number" || typeof trimmed !== "number") return trimmed;
  while (trimmed > start) {
    try {
      if (trimmed - start >= 2 && doc.Range(trimmed - 2, trimmed).Text === "\r\u0007") {
        trimmed -= 2;
        continue;
      }
      var ch = doc.Range(trimmed - 1, trimmed).Text;
      if (!ch || !/^[\r\n\u0007]+$/.test(ch)) break;
      trimmed--;
    } catch (_) {
      break;
    }
  }
  return trimmed;
}

function countLeadingBreaks(doc, pos, maxPos, limit) {
  var count = 0;
  if (!doc || typeof pos !== "number") return 0;
  while (count < limit && pos + count < maxPos) {
    try {
      var ch = doc.Range(pos + count, pos + count + 1).Text;
      if (ch !== "\r" && ch !== "\n") break;
      count++;
    } catch (_) {
      break;
    }
  }
  return count;
}

function findExactRangeInBounds(doc, fromPos, toPos, expected) {
  if (!doc || !expected || typeof fromPos !== "number" || typeof toPos !== "number") return null;
  var expectedCr = expected.indexOf("\r\n") !== -1 ? expected.replace(/\r\n/g, "\r") : null;
  var lengths = expectedCr && expectedCr.length !== expected.length
    ? [expected.length, expectedCr.length]
    : [expected.length];
  var minLen = Math.min.apply(null, lengths);
  var maxLen = Math.max.apply(null, lengths);
  if (toPos - fromPos < minLen) return null;

  var CHUNK = 512;
  var overlap = maxLen + 8;
  for (var chunkStart = fromPos; chunkStart < toPos; chunkStart += CHUNK) {
    var chunkEnd = Math.min(toPos, chunkStart + CHUNK + overlap);
    var chunkText = null;
    try {
      chunkText = doc.Range(chunkStart, chunkEnd).Text;
    } catch (_) {}

    var idx = -1;
    if (typeof chunkText === "string") {
      idx = chunkText.indexOf(expected);
      if (idx === -1 && expectedCr !== null) idx = chunkText.indexOf(expectedCr);
      if (idx === -1) {
        if (chunkEnd >= toPos) break;
        continue;
      }
      // Fast path when chunk text length matches document range span (no inline object shift inside chunk).
      if (chunkText.length === (chunkEnd - chunkStart)) {
        var fastStart = chunkStart + idx;
        var fastEnd = fastStart + expected.length;
        try {
          var ft = doc.Range(fastStart, fastEnd).Text;
          if (ft === expected || (expectedCr !== null && ft === expectedCr)) {
            return { start: fastStart, end: fastEnd };
          }
        } catch (_) {}
      }
    }

    var scanBegin = (typeof chunkText === "string" && idx >= 0 && chunkText.length <= (chunkEnd - chunkStart))
      ? (chunkStart + idx)
      : chunkStart;
    var maxDelta = (expected.indexOf("\n") !== -1 || expected.indexOf("\r") !== -1) ? 4 : 0;
    var scanLimit = Math.min(toPos - 1, chunkStart + CHUNK + overlap - minLen);
    for (var start = scanBegin; start <= scanLimit; start++) {
      for (var li = 0; li < lengths.length; li++) {
        var len = lengths[li];
        for (var delta = 0; delta <= maxDelta; delta++) {
          var end = start + len - delta;
          if (end < fromPos || end > toPos) continue;
          try {
            var rangeText = doc.Range(start, end).Text;
            if (rangeText === expected || (expectedCr !== null && rangeText === expectedCr)) {
              return { start: start, end: end };
            }
          } catch (_) {}
        }
      }
    }
    if (chunkEnd >= toPos) break;
  }
  return null;
}

function detectEnclosingLatexAtCursor(doc, selection, callback) {
  try {
    var para = selection && selection.Paragraphs ? selection.Paragraphs.Item(1) : null;
    if (!para || !para.Range) {
      callback(null, null);
      return;
    }
    var pStart = para.Range.Start;
    var pEnd = typeof para.Range.End === "number" ? para.Range.End : getDocEnd(doc);
    var curPos = selection.Start;
    var pText = para.Range.Text || "";
    var relPos = curPos - pStart;
    try {
      var beforeText = doc.Range(pStart, curPos).Text;
      if (typeof beforeText === "string") relPos = beforeText.length;
    } catch (_) {}
    if (!pText) {
      callback(null, null);
      return;
    }
    analyzeLatexRemote(pText, { mode: "caret", caret_utf16: relPos }, function (err, analysis) {
      if (err) {
        callback(err, null);
        return;
      }
      try {
        if (typeof analysis.enclosing_index !== "number" || !analysis.matches[analysis.enclosing_index]) {
          callback(null, null);
          return;
        }
        var found = analysis.matches[analysis.enclosing_index];
        var leftLen = relPos - found.utf16_start;
        var rightLen = found.utf16_end - relPos;
        var rStart = Math.max(pStart, curPos - leftLen);
        var rEnd = Math.min(pEnd, curPos + rightLen);
        var matchedExact = false;
        try {
          if (doc.Range(rStart, rEnd).Text === found.raw) {
            matchedExact = true;
          } else {
            var resolved = findExactRangeInBounds(
              doc,
              Math.max(pStart, rStart - 8),
              Math.min(pEnd, rEnd + 8),
              found.raw
            );
            if (resolved) {
              rStart = resolved.start;
              rEnd = resolved.end;
              matchedExact = true;
            }
          }
        } catch (_) {}
        if (!matchedExact) {
          wpsLog("ToggleLatex: enclosing range text changed or shifted; aborting to avoid overwriting unrelated text.");
          callback(null, null);
          return;
        }
        callback(null, {
          range: doc.Range(rStart, rEnd),
          start: rStart,
          end: rEnd,
          text: found.raw,
          latex: found.latex,
          strictlyInside: relPos > found.utf16_start && relPos < found.utf16_end
        });
      } catch (rangeErr) {
        wpsLog("ToggleLatex: auto-detection error: " + rangeErr);
        callback(String(rangeErr && rangeErr.message ? rangeErr.message : rangeErr), null);
      }
    });
  } catch (e) {
    wpsLog("ToggleLatex: auto-detection error: " + e);
    callback(String(e && e.message ? e.message : e), null);
  }
}


EqnTideModules.register("document", "formatting");
