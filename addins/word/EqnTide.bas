Attribute VB_Name = "EqnTideMacros"
Option Explicit

Private Const BRIDGE_ROOT As String = "http://127.0.0.1:17890"
Private Const BRIDGE_URL As String = "http://127.0.0.1:17890/convert/snippet"
Private Const SOURCE_APP As String = "word"
Private Const MAX_SNIPPET_CHUNK_ITEMS As Long = 64
Private Const MAX_SNIPPET_CHUNK_BYTES As Long = 4194304
Private Const MAX_FLAT_OPC_BATCH_BYTES As Long = 6291456
Private Const WORD_RECOVERY_REQUIRED As Long = vbObjectError + 130

' Word Key and Category Constants
Private Const wdKeyAlt As Long = 1024
Private Const wdKeyBackslash As Long = 220
Private Const wdKeyCategoryMacro As Long = 1
Private Const wdCollapseEnd As Long = 0
Private Const wdInlineShapeEmbeddedOLEObject As Long = 1
Private Const wdInlineShapeLinkedOLEObject As Long = 2
Private Const wdInlineShapePicture As Long = 3
Private Const wdInlineShapeLinkedPicture As Long = 4
Private Const wdSelectionInlineShape As Long = 7
Private Const wdOMathDisplay As Long = 0

Private Const BRIDGE_ERR_NONE As Long = 0
Private Const BRIDGE_ERR_HTTP As Long = 1
Private Const BRIDGE_ERR_CONNECT As Long = 2

Private Const JSON_NONE As Long = 0
Private Const JSON_STRING As Long = 1
Private Const JSON_NUMBER As Long = 2
Private Const JSON_BOOL As Long = 3
Private Const JSON_NULL As Long = 4
Private Const JSON_OBJECT As Long = 5
Private Const JSON_ARRAY As Long = 6

Private Type LatexMatchSpan
    Utf16Start As Long
    Utf16End As Long
    RawText As String
    LatexText As String
    Delimiter As String
End Type

Private Type BatchSnippetResultItem
    ItemId As String
    Ok As Boolean
    StatusCode As Long
    ResultText As String
    TargetMode As String
    EmfPath As String
    PngPath As String
    PptxPath As String
    Omml As String
    Mathml As String
    Latex As String
    WidthPt As Single
    HeightPt As Single
    DepthPt As Single
    ErrorText As String
End Type

Private Type FlatOpcBatchItem
    IsEquation As Boolean
    Ok As Boolean
    LatexText As String
    ErrorText As String
End Type

' Keep a rich snapshot and story anchor only for the current synchronous mutation.
Private Type WordMutationSnapshot
    Anchor As Object
    Start As Long
    Finish As Long
    StoryLength As Long
    SourceText As String
    SourceXml As String
    Signature As String
    Prefix As String
    PrefixSpan As Long
    Suffix As String
    SuffixSpan As Long
    Phase As String
End Type

Private m_CachedBridgeToken As String
Private m_SnippetHttp As Object
Private m_LastYield As Double
Private m_LastStatus As Double
Private m_ActionSeq As Long
Private m_ActionBusy As Boolean
Private m_ActionOwner As Object
Private m_ActionOwnerInvalidated As Boolean
Private m_Ribbon As IRibbonUI
Private m_AppEvents As EqnTideEvents
Private m_MathTypeCacheProgId As String
Private m_MathTypeCacheInstalled As Boolean
Private m_MathTypeCacheCheckedAt As Double
Private Const MATHTYPE_CACHE_TTL_SECONDS As Double = 60#
Private Const NATIVE_SOURCE_CONFLICT As Long = vbObjectError + 151


Private Function BeginNativeAction() As Boolean
    If m_ActionBusy Then
        MsgBox "An equation conversion is already running. Wait for it to finish.", vbInformation, "EqnTide"
        Exit Function
    End If
    m_ActionBusy = True
    On Error GoTo Unavailable
    Set m_ActionOwner = ActiveDocument
    m_ActionOwnerInvalidated = False
    BeginNativeAction = True
    Exit Function
Unavailable:
    m_ActionBusy = False
    Set m_ActionOwner = Nothing
    MsgBox "Open a document before editing equations.", vbInformation, "EqnTide"
End Function

Private Sub EndNativeAction()
    Set m_ActionOwner = Nothing
    Set m_SnippetHttp = Nothing
    m_ActionBusy = False
End Sub

Private Sub ValidateNativeActionOwner()
    If Not m_ActionBusy Then Exit Sub
    On Error GoTo Changed
    If m_ActionOwnerInvalidated Then GoTo Changed
    If Not (ActiveDocument Is m_ActionOwner) Then GoTo Changed
    Exit Sub
Changed:
    m_ActionOwnerInvalidated = True
    Err.Raise NATIVE_SOURCE_CONFLICT, , "The source document or presentation changed. Start a new equation action."
End Sub

' =========================================================================
' Ribbon Callbacks & Application Double-Click Events
' =========================================================================

Private Sub EnsureAppEvents()
    On Error Resume Next
    If m_AppEvents Is Nothing Then Set m_AppEvents = New EqnTideEvents
    If m_AppEvents.App Is Nothing Then Set m_AppEvents.App = Application
    On Error GoTo 0
End Sub

Public Sub RibbonOnLoad(ribbon As IRibbonUI)
    Set m_Ribbon = ribbon
    EnsureAppEvents
End Sub

Public Sub RibbonInsertEquation(control As IRibbonControl)
    EnsureAppEvents
    InsertEquationMacro
End Sub

Public Sub RibbonEditEquation(control As IRibbonControl)
    EnsureAppEvents
    EditEquationMacro
End Sub

Public Sub RibbonToggleLatex(control As IRibbonControl)
    EnsureAppEvents
    ToggleLatexMacro
End Sub

Public Sub RibbonBatchConverter(control As IRibbonControl)
    EnsureAppEvents
    BatchConverterMacro
End Sub

' =========================================================================
' AutoExec / Event Hook Setup
' =========================================================================

Public Sub AutoExec()
    ' Word loads the global template add-in and ribbon tab automatically from STARTUP.
    EnsureAppEvents
End Sub

Public Sub HandleWindowBeforeDoubleClick(ByVal Sel As Object, ByRef Cancel As Boolean)
    If m_ActionBusy Then Exit Sub
    If Sel Is Nothing Then Exit Sub

    On Error GoTo Cleanup
    Dim omCount As Long
    omCount = 0
    On Error Resume Next
    omCount = Sel.OMaths.Count
    If omCount = 0 Then omCount = Sel.Range.OMaths.Count
    Err.Clear
    On Error GoTo Cleanup
    If omCount > 0 Then Exit Sub

    Dim selStart As Long, selEnd As Long
    selStart = Sel.Start
    selEnd = Sel.End
    If selStart = selEnd Then Exit Sub

    Dim shapes As Object
    Set shapes = Nothing
    On Error Resume Next
    If Sel.InlineShapes.Count > 0 Then
        Set shapes = Sel.InlineShapes
    ElseIf Sel.Range.InlineShapes.Count > 0 Then
        Set shapes = Sel.Range.InlineShapes
    End If
    Err.Clear
    On Error GoTo Cleanup
    If shapes Is Nothing Then Exit Sub
    If shapes.Count <> 1 Then Exit Sub

    Dim picture As Object
    Set picture = shapes.Item(1)
    If picture Is Nothing Then Exit Sub

    Dim picStart As Long, picEnd As Long
    picStart = picture.Range.Start
    picEnd = picture.Range.End
    If selStart > picStart Or selEnd < picEnd Then Exit Sub
    If (selStart <> picStart Or selEnd <> picEnd) And (selEnd - selStart > 128) Then Exit Sub

    Dim shapeType As Long
    shapeType = 0
    On Error Resume Next
    shapeType = picture.Type
    Err.Clear
    On Error GoTo Cleanup

    ' 1. Check OLE ProgID first because EqnTide MathType OLE shapes also carry alt="EqnTide equation".
    Dim progId As String
    progId = ""
    On Error Resume Next
    progId = Trim$(picture.OLEFormat.ProgID)
    Err.Clear
    On Error GoTo Cleanup

    If Len(progId) > 0 Then
        If LCase$(progId) Like "equation.*" Or LCase$(progId) Like "mathtype*" Then
            If IsMathTypeServerInstalled(progId) Then Exit Sub
            Cancel = True
            Application.OnTime When:=Now, Name:="EqnTideMacros.EditEquationMacro"
        End If
        Exit Sub
    End If

    Dim altText As String
    altText = ""
    On Error Resume Next
    altText = picture.AlternativeText
    Err.Clear
    On Error GoTo Cleanup

    If (shapeType = wdInlineShapePicture Or shapeType = wdInlineShapeLinkedPicture) _
        And altText = "EqnTide equation" Then
        Cancel = True
        Application.OnTime When:=Now, Name:="EqnTideMacros.EditEquationMacro"
        Exit Sub
    End If

    If shapeType > 0 _
        And shapeType <> wdInlineShapeEmbeddedOLEObject _
        And shapeType <> wdInlineShapeLinkedOLEObject _
        And shapeType <> wdInlineShapePicture _
        And shapeType <> wdInlineShapeLinkedPicture Then
        Exit Sub
    End If

    Dim shapeXml As String
    shapeXml = CompactFlatOpc(picture.Range.WordOpenXML)
    Dim xmlProgId As String
    xmlProgId = ExtractXmlProgId(shapeXml)
    If Len(xmlProgId) > 0 Then
        If LCase$(xmlProgId) Like "equation.*" Or LCase$(xmlProgId) Like "mathtype*" Then
            If IsMathTypeServerInstalled(xmlProgId) Then Exit Sub
            Cancel = True
            Application.OnTime When:=Now, Name:="EqnTideMacros.EditEquationMacro"
        End If
        Exit Sub
    End If

    If altText = "EqnTide equation" Or HasEmbeddedAppsMfcc(shapeXml) Then
        Cancel = True
        Application.OnTime When:=Now, Name:="EqnTideMacros.EditEquationMacro"
    End If

Cleanup:
End Sub

Private Function IsMathTypeServerInstalled(ByVal progId As String) As Boolean
    Dim keyProgId As String
    keyProgId = Trim$(progId)
    If Len(keyProgId) = 0 Then keyProgId = "Equation.DSMT4"

    Dim lowerKey As String
    lowerKey = LCase$(keyProgId)
    Dim nowSec As Double
    nowSec = Timer
    If m_MathTypeCacheProgId = lowerKey And m_MathTypeCacheCheckedAt > 0# Then
        Dim elapsedSec As Double
        elapsedSec = nowSec - m_MathTypeCacheCheckedAt
        If elapsedSec < 0# Then elapsedSec = elapsedSec + 86400#
        If elapsedSec < MATHTYPE_CACHE_TTL_SECONDS Then
            IsMathTypeServerInstalled = m_MathTypeCacheInstalled
            Exit Function
        End If
    End If

    Dim detected As Boolean
    detected = False

    Dim clsid As String
    clsid = Trim$(ReadRegistryString("HKCR\" & keyProgId & "\CLSID\"))
    If Len(clsid) > 0 Then
        Dim serverKeys(0 To 3) As String
        serverKeys(0) = "HKCR\CLSID\" & clsid & "\LocalServer32\"
        serverKeys(1) = "HKCR\CLSID\" & clsid & "\InprocServer32\"
        serverKeys(2) = "HKCR\WOW6432Node\CLSID\" & clsid & "\LocalServer32\"
        serverKeys(3) = "HKCR\WOW6432Node\CLSID\" & clsid & "\InprocServer32\"

        Dim fso As Object
        Set fso = CreateObject("Scripting.FileSystemObject")
        Dim idx As Long, rawCmd As String, exePath As String
        For idx = 0 To 3
            rawCmd = ReadRegistryString(serverKeys(idx))
            If Len(rawCmd) > 0 Then
                exePath = ExtractExecutablePath(rawCmd)
                If Len(exePath) > 0 Then
                    If fso.FileExists(exePath) Then
                        detected = True
                        Exit For
                    End If
                End If
            End If
        Next idx
    End If

    m_MathTypeCacheProgId = lowerKey
    m_MathTypeCacheInstalled = detected
    m_MathTypeCacheCheckedAt = nowSec
    IsMathTypeServerInstalled = detected
End Function

Private Function ReadRegistryString(ByVal regPath As String) As String
    On Error Resume Next
    Dim wsh As Object
    Set wsh = CreateObject("WScript.Shell")
    ReadRegistryString = CStr(wsh.RegRead(regPath))
    If Err.Number <> 0 Then
        ReadRegistryString = ""
        Err.Clear
    End If
    On Error GoTo 0
End Function

Private Function ExtractExecutablePath(ByVal rawCmd As String) As String
    Dim trimmed As String
    trimmed = Trim$(rawCmd)
    If Len(trimmed) = 0 Then Exit Function

    If Left$(trimmed, 1) = """" Then
        Dim closeQuote As Long
        closeQuote = InStr(2, trimmed, """")
        If closeQuote > 2 Then
            ExtractExecutablePath = Trim$(Mid$(trimmed, 2, closeQuote - 2))
        End If
        Exit Function
    End If

    Dim lowerCmd As String
    lowerCmd = LCase$(trimmed)
    Dim exts(0 To 2) As String
    exts(0) = ".exe"
    exts(1) = ".dll"
    exts(2) = ".ocx"
    Dim idx As Long, pos As Long, endPos As Long, nextCh As String
    For idx = 0 To 2
        pos = InStr(1, lowerCmd, exts(idx), vbBinaryCompare)
        If pos > 0 Then
            endPos = pos + Len(exts(idx)) - 1
            If endPos >= Len(trimmed) Then
                ExtractExecutablePath = Trim$(Left$(trimmed, endPos))
                Exit Function
            End If
            nextCh = Mid$(trimmed, endPos + 1, 1)
            If nextCh = " " Or nextCh = vbTab Or nextCh = "/" Or nextCh = "-" Then
                ExtractExecutablePath = Trim$(Left$(trimmed, endPos))
                Exit Function
            End If
        End If
    Next idx

    Dim spacePos As Long
    spacePos = InStr(1, trimmed, " ")
    If spacePos > 1 Then
        ExtractExecutablePath = Left$(trimmed, spacePos - 1)
    Else
        ExtractExecutablePath = trimmed
    End If
End Function

Private Function ExtractXmlProgId(ByRef xmlText As String) As String
    Dim pos As Long, quoteCh As String, valueStart As Long, valueEnd As Long
    pos = InStr(1, xmlText, "ProgID=", vbTextCompare)
    If pos = 0 Then Exit Function
    quoteCh = Mid$(xmlText, pos + 7, 1)
    If quoteCh <> """" And quoteCh <> "'" Then Exit Function
    valueStart = pos + 8
    valueEnd = InStr(valueStart, xmlText, quoteCh, vbBinaryCompare)
    If valueEnd > valueStart Then
        ExtractXmlProgId = Trim$(Mid$(xmlText, valueStart, valueEnd - valueStart))
    End If
End Function

Private Function HasEmbeddedAppsMfcc(ByRef xmlText As String) As Boolean
    On Error GoTo Failed
    Dim dom As Object, binNode As Object, decodedText As String
    Set dom = LoadWordXml(xmlText)
    For Each binNode In dom.SelectNodes("//*[local-name()='binaryData']")
        binNode.DataType = "bin.base64"
        decodedText = StrConv(binNode.nodeTypedValue, vbUnicode)
        If InStr(1, decodedText, "AppsMFCC", vbBinaryCompare) > 0 Then
            HasEmbeddedAppsMfcc = True
            Exit Function
        End If
    Next binNode
Failed:
End Function

' =========================================================================
' Core Macro: Toggle LaTeX <-> Equation (Alt + \)
' =========================================================================

Public Sub ToggleLatexMacro()
    If Not BeginNativeAction() Then Exit Sub
    Dim prevScreenUpdating As Boolean
    Dim prevPagination As Boolean
    Dim changedPagination As Boolean
    Dim hasUndoRecord As Boolean
    prevScreenUpdating = True
    prevPagination = True
    changedPagination = False

    On Error GoTo ErrorHandler
    Dim sel As Object
    Set sel = Selection

    ' Capture selection and type before toggling Pagination; Word collapses
    ' wdSelectionInlineShape to an insertion point when Options.Pagination changes.
    Dim initialRange As Object
    Set initialRange = sel.Range.Duplicate
    Dim selType As Long
    selType = 0
    On Error Resume Next
    selType = sel.Type
    Err.Clear
    On Error GoTo ErrorHandler

    Dim scope As Object
    Set scope = initialRange.Duplicate
    Dim atCaret As Boolean
    atCaret = (scope.Start = scope.End) And (selType <> wdSelectionInlineShape)
    Dim caretPos As Long
    caretPos = scope.Start

    On Error Resume Next
    prevScreenUpdating = Application.ScreenUpdating
    Application.ScreenUpdating = False
    If Not atCaret And selType <> wdSelectionInlineShape Then
        prevPagination = Application.Options.Pagination
        Application.Options.Pagination = False
        If Err.Number = 0 Then changedPagination = True
        Err.Clear
    End If
    Application.UndoRecord.StartCustomRecord "EqnTide Toggle LaTeX"
    If Err.Number = 0 Then hasUndoRecord = True
    Err.Clear
    On Error GoTo ErrorHandler

    m_LastYield = Timer
    m_LastStatus = m_LastYield

    Dim actionId As String
    actionId = NewActionId("word")

    If atCaret Then Set scope = scope.Paragraphs(1).Range.Duplicate
    Dim txt As String
    txt = scope.Text

    Dim i As Long, handled As Boolean, stepCount As Long
    Dim batchFound As Long, batchConverted As Long
    Dim bridgeAborted As Boolean, lastHttpErr As String, errKind As Long
    Dim subRng As Object

    If Len(txt) > 0 Then
        If HasDelimitedLatexCue(txt) Then
            Dim analyzeMode As String, caretUtf16 As Long
            If atCaret Then
                analyzeMode = "caret"
                If caretPos > scope.Start Then
                    Dim prefixRng As Object
                    Set prefixRng = scope.Duplicate
                    prefixRng.SetRange scope.Start, caretPos
                    caretUtf16 = Len(prefixRng.Text)
                Else
                    caretUtf16 = 0
                End If
            Else
                analyzeMode = "delimited"
                caretUtf16 = -1
            End If

            Dim matches() As LatexMatchSpan
            Dim matchCount As Long, enclosingIndex As Long, isBareLatex As Boolean
            If CallAnalyzeLatex(txt, analyzeMode, caretUtf16, matches, matchCount, enclosingIndex, isBareLatex, errKind, lastHttpErr) Then
                If scope.Text <> txt Then Err.Raise NATIVE_SOURCE_CONFLICT, , "Source conflict: the Word scope changed during analysis."
                If matchCount > 0 Then
                    Dim matchFonts() As Single, matchRanges() As Object
                    ReDim matchRanges(0 To matchCount - 1)
                    ReDim matchFonts(0 To matchCount - 1)
                    Dim scanMin As Long, cumShift As Long, resolveLimit As Long
                    scanMin = scope.Start
                    cumShift = 0
                    If atCaret Then
                        If enclosingIndex >= 0 And enclosingIndex < matchCount Then
                            resolveLimit = enclosingIndex
                        Else
                            resolveLimit = -1
                        End If
                    Else
                        resolveLimit = matchCount - 1
                    End If

                    For i = 0 To resolveLimit
                        Set subRng = ResolveMatchRange(scope, matches(i).RawText, scope.Start + matches(i).Utf16Start + cumShift, scanMin, scope.End)
                        If Not subRng Is Nothing Then
                            Set matchRanges(i) = subRng.Duplicate
                            If Not atCaret Or i = resolveLimit Then
                                matchFonts(i) = EquationFontSize(subRng)
                            End If
                            scanMin = subRng.End
                            cumShift = subRng.End - (scope.Start + matches(i).Utf16End)
                        Else
                            If Not atCaret Then
                                Err.Raise vbObjectError + 112, , "Word's text range differs from the selected formula. Select the formula alone."
                            End If
                            Set matchRanges(i) = Nothing
                        End If
                        If (i And 31) = 0 Then UpdateProgressStatus m_LastStatus, i, 0
                        YieldIfNeeded m_LastYield
                    Next i

                    If atCaret Then
                        If resolveLimit >= 0 Then
                            If Not matchRanges(resolveLimit) Is Nothing Then
                                batchFound = 1
                                Dim singleRanges(0 To 0) As Object, singleItems(0 To 0) As String, singleRawTexts(0 To 0) As String
                                Set singleRanges(0) = matchRanges(resolveLimit)
                                singleItems(0) = BuildBatchItemJson("0", matches(resolveLimit).LatexText, "latex", "flat_opc_mathtype", matchFonts(resolveLimit))
                                singleRawTexts(0) = matches(resolveLimit).RawText
                                FlushWordLatexBatch actionId, singleRanges, singleItems, singleRawTexts, 1, True, 1, stepCount, batchConverted, bridgeAborted, lastHttpErr
                                handled = True
                            End If
                        End If
                    Else
                        batchFound = matchCount
                        Dim chunkRanges() As Object, chunkItems() As String, chunkRawTexts() As String
                        ReDim chunkRanges(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
                        ReDim chunkItems(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
                        ReDim chunkRawTexts(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
                        Dim chunkCount As Long, chunkBytes As Long, itemJson As String
                        chunkCount = 0
                        chunkBytes = 0

                        For i = matchCount - 1 To 0 Step -1
                            itemJson = BuildBatchItemJson(CStr(i), matches(i).LatexText, "latex", "flat_opc_mathtype", matchFonts(i))
                            If chunkCount > 0 And (chunkCount >= MAX_SNIPPET_CHUNK_ITEMS Or chunkBytes + Len(itemJson) > MAX_SNIPPET_CHUNK_BYTES) Then
                                FlushWordLatexBatch actionId, chunkRanges, chunkItems, chunkRawTexts, chunkCount, False, matchCount, stepCount, batchConverted, bridgeAborted, lastHttpErr
                                chunkCount = 0
                                chunkBytes = 0
                                If bridgeAborted Then Exit For
                            End If
                            Set chunkRanges(chunkCount) = matchRanges(i)
                            Set matchRanges(i) = Nothing
                            chunkItems(chunkCount) = itemJson
                            chunkRawTexts(chunkCount) = matches(i).RawText
                            chunkCount = chunkCount + 1
                            chunkBytes = chunkBytes + Len(itemJson)
                            YieldIfNeeded m_LastYield
                        Next i
                        Erase matchRanges
                        If chunkCount > 0 And Not bridgeAborted Then
                            FlushWordLatexBatch actionId, chunkRanges, chunkItems, chunkRawTexts, chunkCount, False, matchCount, stepCount, batchConverted, bridgeAborted, lastHttpErr
                        Else
                            ReleaseBatchSlots chunkRanges, chunkItems, chunkCount
                        End If
                        chunkCount = 0
                        chunkBytes = 0
                        handled = True
                    End If
                End If
            Else
                If errKind = BRIDGE_ERR_CONNECT Then
                    bridgeAborted = True
                ElseIf Len(lastHttpErr) > 0 Then
                    ReportClientError actionId, "", "toggle_tex", "analyze_latex", lastHttpErr, Left$(txt, 200)
                    MsgBox lastHttpErr, vbExclamation, "EqnTide Bridge"
                    bridgeAborted = True
                End If
            End If
        End If
    End If
    If bridgeAborted Or handled Then GoTo Cleanup

    Set scope = initialRange.Duplicate
    Dim origStart As Long, origEnd As Long, origStoryLen As Long
    origStart = scope.Start
    origEnd = scope.End
    origStoryLen = scope.StoryLength

    Dim omCountInitial As Long
    omCountInitial = scope.OMaths.Count
    If omCountInitial = 0 And atCaret Then omCountInitial = sel.OMaths.Count

    Dim shapesCol As Object, shape As Object, shapeRange As Object, shapeXml As String
    Dim clickedShape As Object
    Set shapesCol = scope.InlineShapes
    If shapesCol.Count = 0 Then Set shapesCol = sel.InlineShapes
    Dim rawShapeCount As Long, scanIdx As Long, totalProgress As Long
    Dim pass1Starts() As Long, pass1Ends() As Long, pass1Count As Long
    pass1Count = 0
    rawShapeCount = shapesCol.Count
    If rawShapeCount = 0 Then
        Set clickedShape = FindWordClickedInlineShape(sel, scope)
        If Not clickedShape Is Nothing Then rawShapeCount = 1
    End If
    scanIdx = 0
    If rawShapeCount > 0 Then
        Dim allShapes() As Object, shapeStarts() As Long, shapeEnds() As Long
        ReDim allShapes(1 To rawShapeCount)
        ReDim shapeStarts(1 To rawShapeCount)
        ReDim shapeEnds(1 To rawShapeCount)
        Dim cls As Long, shpSpanStart As Long, shpSpanEnd As Long, shpSpanValid As Boolean, shpOverlapIdx As Long
        If Not clickedShape Is Nothing Then
            scanIdx = 1
            Set allShapes(1) = clickedShape
            On Error Resume Next
            shapeStarts(1) = clickedShape.Range.Start
            shapeEnds(1) = clickedShape.Range.End
            If Err.Number <> 0 Then
                shapeStarts(1) = 0
                shapeEnds(1) = 0
            End If
            Err.Clear
            On Error GoTo ErrorHandler
        Else
            For Each shape In shapesCol
                shpSpanValid = False
                On Error Resume Next
                shpSpanStart = shape.Range.Start
                shpSpanEnd = shape.Range.End
                If Err.Number = 0 And shpSpanEnd > shpSpanStart Then shpSpanValid = True
                Err.Clear
                On Error GoTo ErrorHandler
                shpOverlapIdx = 0
                If shpSpanValid And scanIdx > 0 Then
                    shpOverlapIdx = FindOverlappingSpanIndex(shpSpanStart, shpSpanEnd, shapeStarts, shapeEnds, scanIdx)
                End If
                If shpOverlapIdx > 0 Then
                    If shpSpanStart <= shapeStarts(shpOverlapIdx) And shpSpanEnd > shapeEnds(shpOverlapIdx) Then
                        Set allShapes(shpOverlapIdx) = shape
                        shapeStarts(shpOverlapIdx) = shpSpanStart
                        shapeEnds(shpOverlapIdx) = shpSpanEnd
                    End If
                Else
                    scanIdx = scanIdx + 1
                    If scanIdx > UBound(allShapes) Then
                        ReDim Preserve allShapes(1 To scanIdx + 64)
                        ReDim Preserve shapeStarts(1 To scanIdx + 64)
                        ReDim Preserve shapeEnds(1 To scanIdx + 64)
                    End If
                    Set allShapes(scanIdx) = shape
                    If shpSpanValid Then
                        shapeStarts(scanIdx) = shpSpanStart
                        shapeEnds(scanIdx) = shpSpanEnd
                    End If
                End If
                If (scanIdx And 31) = 0 Then UpdateProgressStatus m_LastStatus, scanIdx, 0
                YieldIfNeeded m_LastYield
            Next shape
        End If
        Erase shapeStarts
        Erase shapeEnds

        Dim shpChunkRanges() As Object, shpChunkItems() As String
        ReDim shpChunkRanges(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
        ReDim shpChunkItems(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
        Dim shpChunkCount As Long, shpChunkBytes As Long, shpItemJson As String
        shpChunkCount = 0
        shpChunkBytes = 0

        Dim shpLastIdx As Long, shpFirstIdx As Long, shpSpanCount As Long
        Dim hasCandidate As Boolean, shpScanPos As Long
        Dim shpBatchRange As Object, shpBatchXml As String, shpRangeReady As Boolean, shpBulkHandled As Boolean
        Dim shpStatus As String, shpItems() As FlatOpcBatchItem, shpItemCount As Long
        Dim shpErrKind As Long, shpErrMsg As String, shpChunkIdx As Long

        totalProgress = scanIdx + omCountInitial
        shpLastIdx = scanIdx
        Do While shpLastIdx >= 1 And Not bridgeAborted
            shpFirstIdx = shpLastIdx - MAX_SNIPPET_CHUNK_ITEMS + 1
            If shpFirstIdx < 1 Then shpFirstIdx = 1
            shpSpanCount = shpLastIdx - shpFirstIdx + 1
            shpBulkHandled = False

            hasCandidate = False
            For shpScanPos = shpFirstIdx To shpLastIdx
                If QuickClassifyShape(allShapes(shpScanPos)) >= 0 Then
                    hasCandidate = True
                    Exit For
                End If
            Next shpScanPos

            If Not hasCandidate Then
                stepCount = stepCount + shpSpanCount
                UpdateProgressStatus m_LastStatus, stepCount, totalProgress
                YieldIfNeeded m_LastYield
            Else
                If shpSpanCount > 1 Then
                    shpRangeReady = False
                    shpBatchXml = ""
                    On Error Resume Next
                    Set shpBatchRange = scope.Duplicate
                    If allShapes(shpFirstIdx).Range.Start < allShapes(shpLastIdx).Range.Start Then
                        shpBatchRange.SetRange allShapes(shpFirstIdx).Range.Start, allShapes(shpLastIdx).Range.End
                        If Err.Number = 0 Then
                            If shpBatchRange.InlineShapes.Count = shpSpanCount Then
                                shpBatchXml = CompactFlatOpc(shpBatchRange.WordOpenXML)
                                If Err.Number = 0 And Len(shpBatchXml) > 0 And Len(shpBatchXml) <= MAX_FLAT_OPC_BATCH_BYTES Then
                                    shpRangeReady = True
                                End If
                            End If
                        End If
                    End If
                    Err.Clear
                    On Error GoTo ErrorHandler

                    If shpRangeReady Then
                        Dim shpSources() As Object, sourceIndex As Long
                        ReDim shpSources(0 To shpSpanCount - 1)
                        For sourceIndex = 0 To shpSpanCount - 1
                            Set shpSources(sourceIndex) = CaptureWordSource(allShapes(shpFirstIdx + sourceIndex).Range)
                        Next sourceIndex
                        If CallConvertFlatOpcBatch(actionId, shpBatchXml, "inline_shapes", shpSpanCount, shpStatus, shpItems, shpItemCount, shpErrKind, shpErrMsg) Then
                            shpBatchXml = ""
                            If shpStatus = "ok" And shpItemCount = shpSpanCount Then
                                shpBulkHandled = True
                                For shpChunkIdx = shpSpanCount - 1 To 0 Step -1
                                    If shpItems(shpChunkIdx).IsEquation Then
                                        handled = True
                                        batchFound = batchFound + 1
                                        If shpItems(shpChunkIdx).Ok And Len(shpItems(shpChunkIdx).LatexText) > 0 Then
                                            Dim repStart As Long, repOrigEnd As Long, beforeStoryLen As Long, afterStoryLen As Long
                                            Set shapeRange = ValidateWordSource(shpSources(shpChunkIdx))
                                            TrimTrailingRangeBreaks shapeRange
                                            repStart = shapeRange.Start
                                            repOrigEnd = shapeRange.End
                                            beforeStoryLen = scope.StoryLength
                                            If TryReplaceWordRange(shapeRange, "$" & shpItems(shpChunkIdx).LatexText & "$", lastHttpErr, Nothing) Then
                                                batchConverted = batchConverted + 1
                                                afterStoryLen = scope.StoryLength
                                                RecordConvertedSpan pass1Starts, pass1Ends, pass1Count, repStart, repOrigEnd, repOrigEnd + (afterStoryLen - beforeStoryLen)
                                            End If
                                            Set shapeRange = Nothing
                                        ElseIf Len(shpItems(shpChunkIdx).ErrorText) > 0 Then
                                            lastHttpErr = shpItems(shpChunkIdx).ErrorText
                                        End If
                                    End If
                                    Set shpSources(shpChunkIdx) = Nothing
                                    stepCount = stepCount + 1
                                    UpdateProgressStatus m_LastStatus, stepCount, totalProgress
                                    YieldIfNeeded m_LastYield
                                Next shpChunkIdx
                            End If
                        Else
                            shpBatchXml = ""
                            If shpErrKind = BRIDGE_ERR_CONNECT Then
                                bridgeAborted = True
                            ElseIf Len(shpErrMsg) > 0 Then
                                lastHttpErr = shpErrMsg
                                ReportClientError actionId, "", "toggle_tex", "convert_flat_opc_shape", shpErrMsg, ""
                                MsgBox shpErrMsg, vbExclamation, "EqnTide Bridge"
                                bridgeAborted = True
                            End If
                        End If
                        Erase shpSources
                    End If
                    shpBatchXml = ""
                End If

                If bridgeAborted Then
                    ReleaseBatchSlots shpChunkRanges, shpChunkItems, shpChunkCount
                    Exit Do
                End If
                If Not shpBulkHandled Then
                    For i = shpLastIdx To shpFirstIdx Step -1
                        Set shape = allShapes(i)
                        Set allShapes(i) = Nothing
                        Set shapeRange = shape.Range.Duplicate
                        cls = QuickClassifyShape(shape)
                        If cls >= 0 Then
                            shapeXml = ""
                            On Error Resume Next
                            shapeXml = shapeRange.WordOpenXML
                            On Error GoTo ErrorHandler
                            If cls = 1 Then
                                batchFound = batchFound + 1
                            ElseIf IsEquationShape(shape, shapeXml) Then
                                batchFound = batchFound + 1
                            Else
                                shapeXml = ""
                            End If
                            Set shape = Nothing
                            If Len(shapeXml) > 0 Then
                                shpItemJson = BuildBatchItemJson(CStr(i), CompactFlatOpc(shapeXml), "flat_opc_mathtype", "latex", 12)
                                shapeXml = ""
                                If shpChunkCount > 0 And (shpChunkCount >= MAX_SNIPPET_CHUNK_ITEMS Or shpChunkBytes + Len(shpItemJson) > MAX_SNIPPET_CHUNK_BYTES) Then
                                    FlushWordShapeBatch actionId, shpChunkRanges, shpChunkItems, shpChunkCount, totalProgress, stepCount, batchConverted, bridgeAborted, lastHttpErr, scope, pass1Starts, pass1Ends, pass1Count
                                    shpChunkCount = 0
                                    shpChunkBytes = 0
                                    If bridgeAborted Then Exit For
                                End If
                                Set shpChunkRanges(shpChunkCount) = shapeRange
                                Set shapeRange = Nothing
                                shpChunkItems(shpChunkCount) = shpItemJson
                                shpItemJson = ""
                                shpChunkCount = shpChunkCount + 1
                                shpChunkBytes = shpChunkBytes + Len(shpChunkItems(shpChunkCount - 1))
                                handled = True
                            Else
                                Set shapeRange = Nothing
                                stepCount = stepCount + 1
                                UpdateProgressStatus m_LastStatus, stepCount, totalProgress
                            End If
                        Else
                            Set shape = Nothing
                            Set shapeRange = Nothing
                            stepCount = stepCount + 1
                            UpdateProgressStatus m_LastStatus, stepCount, totalProgress
                        End If
                        YieldIfNeeded m_LastYield
                    Next i
                    If shpChunkCount > 0 And Not bridgeAborted Then
                        FlushWordShapeBatch actionId, shpChunkRanges, shpChunkItems, shpChunkCount, totalProgress, stepCount, batchConverted, bridgeAborted, lastHttpErr, scope, pass1Starts, pass1Ends, pass1Count
                    Else
                        ReleaseBatchSlots shpChunkRanges, shpChunkItems, shpChunkCount
                    End If
                    shpChunkCount = 0
                    shpChunkBytes = 0
                End If
            End If

            For i = shpFirstIdx To shpLastIdx
                Set allShapes(i) = Nothing
            Next i
            shpLastIdx = shpFirstIdx - 1
        Loop
    End If
    If bridgeAborted Then GoTo Cleanup

    ' Restore scope with StoryLength delta so Pass 2 OMaths stays accurate after Pass 1 edits.
    Dim newEnd As Long, storyLimit As Long
    storyLimit = scope.StoryLength
    newEnd = origEnd + (storyLimit - origStoryLen)
    If newEnd < origStart Then newEnd = origStart
    If newEnd > storyLimit Then newEnd = storyLimit
    On Error Resume Next
    scope.SetRange origStart, newEnd
    If Err.Number <> 0 Then
        Err.Clear
        Set scope = initialRange.Duplicate
    End If
    On Error GoTo ErrorHandler

    Dim omathsCol As Object, om As Object, mathRange As Object
    Set omathsCol = scope.OMaths
    If omathsCol.Count = 0 And atCaret Then Set omathsCol = sel.OMaths
    Dim omCount As Long, omIdx As Long
    omCount = omathsCol.Count
    If omCount > 0 Then
        Dim omList() As Object, omStarts() As Long, omEnds() As Long
        ReDim omList(1 To omCount)
        ReDim omStarts(1 To omCount)
        ReDim omEnds(1 To omCount)
        Dim omStart As Long, omEnd As Long, omSpanValid As Boolean, omOverlapIdx As Long
        omIdx = 0
        For Each om In omathsCol
            omSpanValid = False
            On Error Resume Next
            omStart = om.Range.Start
            omEnd = om.Range.End
            If Err.Number = 0 And omEnd > omStart Then omSpanValid = True
            Err.Clear
            On Error GoTo ErrorHandler
            If omSpanValid And pass1Count > 0 Then
                If FindOverlappingSpanIndex(omStart, omEnd, pass1Starts, pass1Ends, pass1Count) > 0 Then
                    omSpanValid = False
                End If
            End If
            If omSpanValid Then
                omOverlapIdx = 0
                If omIdx > 0 Then
                    omOverlapIdx = FindOverlappingSpanIndex(omStart, omEnd, omStarts, omEnds, omIdx)
                End If
                If omOverlapIdx > 0 Then
                    If omStart <= omStarts(omOverlapIdx) And omEnd > omEnds(omOverlapIdx) Then
                        Set omList(omOverlapIdx) = om
                        omStarts(omOverlapIdx) = omStart
                        omEnds(omOverlapIdx) = omEnd
                    End If
                Else
                    omIdx = omIdx + 1
                    If omIdx > UBound(omList) Then
                        ReDim Preserve omList(1 To omIdx + 64)
                        ReDim Preserve omStarts(1 To omIdx + 64)
                        ReDim Preserve omEnds(1 To omIdx + 64)
                    End If
                    Set omList(omIdx) = om
                    omStarts(omIdx) = omStart
                    omEnds(omIdx) = omEnd
                End If
            End If
            YieldIfNeeded m_LastYield
        Next om
        Erase omStarts
        Erase omEnds

        If omIdx > 0 Then
        Dim omChunkObjs() As Object, omChunkItems() As String
        ReDim omChunkObjs(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
        ReDim omChunkItems(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
        Dim omChunkCount As Long, omChunkBytes As Long, omItemJson As String
        omChunkCount = 0
        omChunkBytes = 0

        Dim omLastIdx As Long, omFirstIdx As Long, omSpanCount As Long
        Dim omBatchRange As Object, omBatchXml As String, omRangeReady As Boolean, omBulkHandled As Boolean
        Dim omStatus As String, omItems() As FlatOpcBatchItem, omItemCount As Long
        Dim omErrKind As Long, omErrMsg As String, omChunkIdx As Long

        totalProgress = scanIdx + omIdx
        omLastIdx = omIdx
        Do While omLastIdx >= 1 And Not bridgeAborted
            omFirstIdx = omLastIdx - MAX_SNIPPET_CHUNK_ITEMS + 1
            If omFirstIdx < 1 Then omFirstIdx = 1
            omSpanCount = omLastIdx - omFirstIdx + 1
            batchFound = batchFound + omSpanCount
            handled = True
            omBulkHandled = False

            If omSpanCount > 1 Then
                omRangeReady = False
                omBatchXml = ""
                On Error Resume Next
                Set omBatchRange = scope.Duplicate
                If omList(omFirstIdx).Range.Start < omList(omLastIdx).Range.Start Then
                    omBatchRange.SetRange omList(omFirstIdx).Range.Start, omList(omLastIdx).Range.End
                    If Err.Number = 0 Then
                        If omBatchRange.OMaths.Count = omSpanCount Then
                            omBatchXml = CompactFlatOpc(omBatchRange.WordOpenXML)
                            If Err.Number = 0 And Len(omBatchXml) > 0 And Len(omBatchXml) <= MAX_FLAT_OPC_BATCH_BYTES Then
                                omRangeReady = True
                            End If
                        End If
                    End If
                End If
                Err.Clear
                On Error GoTo ErrorHandler

                If omRangeReady Then
                        Dim omSources() As Object
                        ReDim omSources(0 To omSpanCount - 1)
                        For sourceIndex = 0 To omSpanCount - 1
                            Set omSources(sourceIndex) = CaptureWordSource(omList(omFirstIdx + sourceIndex).Range)
                        Next sourceIndex
                    If CallConvertFlatOpcBatch(actionId, omBatchXml, "omaths", omSpanCount, omStatus, omItems, omItemCount, omErrKind, omErrMsg) Then
                        omBatchXml = ""
                        If omStatus = "ok" And omItemCount = omSpanCount Then
                            omBulkHandled = True
                            For omChunkIdx = omSpanCount - 1 To 0 Step -1
                                Set subRng = ValidateWordSource(omSources(omChunkIdx))
                                Set om = omList(omFirstIdx + omChunkIdx)
                                Set omList(omFirstIdx + omChunkIdx) = Nothing
                                If omItems(omChunkIdx).Ok And Len(omItems(omChunkIdx).LatexText) > 0 Then
                                    If TryReplaceWordOMath(om, omItems(omChunkIdx).LatexText, lastHttpErr) Then batchConverted = batchConverted + 1
                                ElseIf Len(omItems(omChunkIdx).ErrorText) > 0 Then
                                    lastHttpErr = omItems(omChunkIdx).ErrorText
                                End If
                                Set om = Nothing
                                Set subRng = Nothing
                                Set omSources(omChunkIdx) = Nothing
                                stepCount = stepCount + 1
                                UpdateProgressStatus m_LastStatus, stepCount, totalProgress
                                YieldIfNeeded m_LastYield
                            Next omChunkIdx
                        End If
                    Else
                        omBatchXml = ""
                        If omErrKind = BRIDGE_ERR_CONNECT Then
                            bridgeAborted = True
                        ElseIf Len(omErrMsg) > 0 Then
                            lastHttpErr = omErrMsg
                            ReportClientError actionId, "", "toggle_tex", "convert_flat_opc_omml", omErrMsg, ""
                            MsgBox omErrMsg, vbExclamation, "EqnTide Bridge"
                            bridgeAborted = True
                        End If
                    End If
                    Erase omSources
                End If
                omBatchXml = ""
            End If

            If bridgeAborted Then
                ReleaseBatchSlots omChunkObjs, omChunkItems, omChunkCount
                Exit Do
            End If
            If Not omBulkHandled Then
                For i = omLastIdx To omFirstIdx Step -1
                    Set om = omList(i)
                    Set omList(i) = Nothing
                    Set mathRange = om.Range.Duplicate
                    omItemJson = BuildBatchItemJson(CStr(i), CompactFlatOpc(mathRange.WordOpenXML), "flat_opc_omml", "latex", 12)
                    Set mathRange = Nothing
                    If omChunkCount > 0 And (omChunkCount >= MAX_SNIPPET_CHUNK_ITEMS Or omChunkBytes + Len(omItemJson) > MAX_SNIPPET_CHUNK_BYTES) Then
                        FlushWordOMathBatch actionId, omChunkObjs, omChunkItems, omChunkCount, totalProgress, stepCount, batchConverted, bridgeAborted, lastHttpErr
                        omChunkCount = 0
                        omChunkBytes = 0
                        If bridgeAborted Then Exit For
                    End If
                    Set omChunkObjs(omChunkCount) = om
                    Set om = Nothing
                    omChunkItems(omChunkCount) = omItemJson
                    omItemJson = ""
                    omChunkCount = omChunkCount + 1
                    omChunkBytes = omChunkBytes + Len(omChunkItems(omChunkCount - 1))
                    YieldIfNeeded m_LastYield
                Next i
                If omChunkCount > 0 And Not bridgeAborted Then
                    FlushWordOMathBatch actionId, omChunkObjs, omChunkItems, omChunkCount, totalProgress, stepCount, batchConverted, bridgeAborted, lastHttpErr
                Else
                    ReleaseBatchSlots omChunkObjs, omChunkItems, omChunkCount
                End If
                omChunkCount = 0
                omChunkBytes = 0
            End If

            For i = omFirstIdx To omLastIdx
                Set omList(i) = Nothing
            Next i
            omLastIdx = omFirstIdx - 1
        Loop
        End If
    End If
    Erase pass1Starts
    Erase pass1Ends
    If bridgeAborted Or handled Then GoTo Cleanup
    If atCaret Then
        MsgBox "Place the cursor inside a delimited LaTeX formula or select an equation.", vbInformation, "EqnTide"
    Else
        If rawShapeCount > 0 Or omCount > 0 Or Len(Trim$(txt)) = 0 Then
            MsgBox "Place the cursor inside a delimited LaTeX formula or select an equation.", vbInformation, "EqnTide"
            GoTo Cleanup
        End If
        Dim bareMatches() As LatexMatchSpan
        Dim bareMatchCount As Long, bareEnclosing As Long, bareOk As Boolean
        If Not CallAnalyzeLatex(txt, "bare_check", -1, bareMatches, bareMatchCount, bareEnclosing, bareOk, errKind, lastHttpErr) Then
            If errKind = BRIDGE_ERR_CONNECT Then
                bridgeAborted = True
            ElseIf Len(lastHttpErr) > 0 Then
                ReportClientError actionId, "", "toggle_tex", "analyze_latex_bare", lastHttpErr, Left$(txt, 200)
                MsgBox lastHttpErr, vbExclamation, "EqnTide Bridge"
            End If
            GoTo Cleanup
        End If
        If Not bareOk Then
            MsgBox "Place the cursor inside a delimited LaTeX formula or select an equation.", vbInformation, "EqnTide"
            GoTo Cleanup
        End If
        Dim cleanLatex As String
        cleanLatex = Trim$(txt)
        Do While Len(cleanLatex) > 0 And (Right$(cleanLatex, 1) = vbCr Or Right$(cleanLatex, 1) = vbLf)
            cleanLatex = Left$(cleanLatex, Len(cleanLatex) - 1)
        Loop
        cleanLatex = Trim$(cleanLatex)
        If Len(cleanLatex) > 0 Then
            If initialRange.Text <> txt Then Err.Raise NATIVE_SOURCE_CONFLICT, , "Source conflict: the Word selection changed during analysis."
            batchFound = 1
            Dim bareSource As Object, bareTarget As Object
            Set bareSource = CaptureWordSource(initialRange)
            Dim opc As String
            opc = CallBridgeEx(cleanLatex, "latex", "flat_opc_mathtype", False, errKind, lastHttpErr, EquationFontSize(initialRange), actionId, "toggle_tex")
            If errKind = BRIDGE_ERR_CONNECT Then
                bridgeAborted = True
            ElseIf errKind = BRIDGE_ERR_HTTP Then
                ReportClientError actionId, "", "toggle_tex", "convert_bare", lastHttpErr, Left$(cleanLatex, 200)
                MsgBox lastHttpErr, vbExclamation, "EqnTide Bridge"
                bridgeAborted = True
            ElseIf Len(opc) > 0 Then
                Set bareTarget = ValidateWordSource(bareSource)
                InsertFlatOpcInline bareTarget, opc, True
                batchConverted = 1
            End If
        End If
    End If

Cleanup:
    On Error Resume Next
    If hasUndoRecord Then Application.UndoRecord.EndCustomRecord
    If changedPagination Then Application.Options.Pagination = prevPagination
    Application.ScreenUpdating = prevScreenUpdating
    Application.StatusBar = False
    On Error GoTo 0
    If Not bridgeAborted Then
        If batchFound > 1 Then
            Dim summaryHeading As String, summaryStyle As Long
            If batchConverted = batchFound Then
                summaryHeading = "Toggle LaTeX Succeeded!"
                summaryStyle = vbInformation
            Else
                summaryHeading = "Toggle LaTeX completed with errors."
                summaryStyle = vbExclamation
            End If
            MsgBox summaryHeading & vbCrLf & vbCrLf & _
                   "Found: " & batchFound & vbCrLf & _
                   "Converted: " & batchConverted & vbCrLf & _
                   "Errors: " & (batchFound - batchConverted), summaryStyle, "EqnTide"
        ElseIf batchFound = 1 And batchConverted = 0 And Len(lastHttpErr) > 0 Then
            MsgBox lastHttpErr, vbExclamation, "EqnTide Bridge"
        End If
    End If
    GoTo ToggleActionCleanup

ErrorHandler:
    Dim errDesc As String, errNum As Long
    errNum = Err.Number
    errDesc = Err.Description
    If Len(errDesc) = 0 Then errDesc = "VBA Error " & CStr(errNum)
    On Error GoTo -1
    On Error Resume Next
    If hasUndoRecord Then Application.UndoRecord.EndCustomRecord
    If changedPagination Then Application.Options.Pagination = prevPagination
    Application.ScreenUpdating = prevScreenUpdating
    Application.StatusBar = False
    On Error GoTo 0
    ReportClientError actionId, "", "toggle_tex", "toggle_latex_macro", errDesc, Left$(txt, 200)
    MsgBox "Error in Toggle LaTeX: " & errDesc & vbCrLf & _
        "Found: " & batchFound & vbCrLf & "Converted: " & batchConverted & vbCrLf & _
        "Errors: " & (batchFound - batchConverted), vbExclamation, "EqnTide"
ToggleActionCleanup:
    EndNativeAction

End Sub

Private Sub ReleaseBatchSlots(ByRef objSlots() As Object, ByRef itemSlots() As String, ByVal slotCount As Long)
    Dim slotIndex As Long
    For slotIndex = 0 To slotCount - 1
        Set objSlots(slotIndex) = Nothing
        itemSlots(slotIndex) = ""
    Next slotIndex
End Sub

Private Sub FlushWordLatexBatch( _
    ByVal actionId As String, _
    ByRef chunkRanges() As Object, _
    ByRef chunkItems() As String, _
    ByRef chunkRawTexts() As String, _
    ByVal chunkCount As Long, _
    ByVal moveCursorAfter As Boolean, _
    ByVal totalCount As Long, _
    ByRef stepCount As Long, _
    ByRef batchConverted As Long, _
    ByRef bridgeAborted As Boolean, _
    ByRef lastHttpErr As String _
)
    If chunkCount <= 0 Then Exit Sub
    Dim sources() As Object, sourceIndex As Long, original As Object
    ReDim sources(0 To chunkCount - 1)
    For sourceIndex = 0 To chunkCount - 1
        Set original = chunkRanges(sourceIndex)
        If original.Text <> chunkRawTexts(sourceIndex) Then Err.Raise NATIVE_SOURCE_CONFLICT, , "Source conflict: a LaTeX span changed before conversion."
        chunkRawTexts(sourceIndex) = ""
        Set sources(sourceIndex) = CaptureWordSource(original)
    Next sourceIndex
    Set original = Nothing
    Dim results() As BatchSnippetResultItem
    Dim resultCount As Long, errKind As Long, errMsg As String, callOk As Boolean
    callOk = CallBridgeSnippets(actionId, "toggle_tex", chunkItems, chunkCount, results, resultCount, errKind, errMsg)
    ReleaseBatchSlots chunkRanges, chunkItems, chunkCount
    If Not callOk Then
        Erase sources
        If errKind = BRIDGE_ERR_CONNECT Then
            bridgeAborted = True
        ElseIf Len(errMsg) > 0 Then
            lastHttpErr = errMsg
            ReportClientError actionId, "", "toggle_tex", "convert_snippets_latex", errMsg, ""
        End If
        Exit Sub
    End If

    Dim applyCount As Long, idx As Long, subRng As Object
    applyCount = chunkCount
    If resultCount < applyCount Then applyCount = resultCount
    For idx = 0 To applyCount - 1
        If results(idx).Ok And Len(results(idx).ResultText) > 0 Then
            Set subRng = ValidateWordSource(sources(idx))
            If TryInsertWordPackage(subRng, results(idx).ResultText, moveCursorAfter, lastHttpErr) Then batchConverted = batchConverted + 1
            Set subRng = Nothing
        ElseIf Len(results(idx).ErrorText) > 0 Then
            lastHttpErr = results(idx).ErrorText
        End If
        results(idx).ResultText = ""
        Set sources(idx) = Nothing
        stepCount = stepCount + 1
        UpdateProgressStatus m_LastStatus, stepCount, totalCount
        YieldIfNeeded m_LastYield
    Next idx
    Erase sources
End Sub

Private Function IsWordDisplayOMath(ByVal om As Object) As Boolean
    Dim omType As Long
    omType = -1
    On Error Resume Next
    omType = om.Type
    Err.Clear
    On Error GoTo 0
    If omType = wdOMathDisplay Then
        IsWordDisplayOMath = True
        Exit Function
    End If
    Dim parentPara As Object
    Set parentPara = Nothing
    On Error Resume Next
    Set parentPara = om.ParentOMathPara
    Err.Clear
    On Error GoTo 0
    If Not parentPara Is Nothing Then
        IsWordDisplayOMath = True
    End If
End Function

Private Sub ReplaceWordOMathWithLatex(ByVal om As Object, ByVal latexStr As String, Optional ByVal moveCursorAfter As Boolean = False)
    Dim mathRange As Object, wrappedLatex As String
    Set mathRange = om.Range.Duplicate
    TrimTrailingRangeBreaks mathRange
    If IsWordDisplayOMath(om) Then
        wrappedLatex = "$$" & latexStr & "$$"
    Else
        wrappedLatex = "$" & latexStr & "$"
    End If
    ReplaceWordRangeWithLatex mathRange, wrappedLatex, om, moveCursorAfter
End Sub

Private Function TryReplaceWordOMath(ByVal nativeMath As Object, ByVal latexText As String, ByRef errorText As String, Optional ByVal moveCursorAfter As Boolean = False) As Boolean
    On Error GoTo Failed
    ReplaceWordOMathWithLatex nativeMath, latexText, moveCursorAfter
    TryReplaceWordOMath = True
    Exit Function
Failed:
    Dim errorNumber As Long
    errorNumber = Err.Number
    errorText = Err.Description
    If errorNumber = WORD_RECOVERY_REQUIRED Or errorNumber = NATIVE_SOURCE_CONFLICT Then Err.Raise errorNumber, , errorText
End Function

Private Sub ReplaceWordRangeWithLatex(ByVal target As Object, ByVal latexText As String, ByVal nativeMath As Object, Optional ByVal moveCursorAfter As Boolean = False)
    Dim normalizedText As String
    normalizedText = Replace$(Replace$(latexText, vbCrLf, vbCr), vbLf, vbCr)
    Dim snapshot As WordMutationSnapshot
    CaptureWordMutation target, snapshot
    On Error GoTo Failed
    snapshot.Phase = "mutating"
    If Not nativeMath Is Nothing Then
        Dim expectedAfterRemove As Long, leftoverLen As Long, cleanMathRng As Object
        expectedAfterRemove = snapshot.StoryLength - (snapshot.Finish - snapshot.Start)
        On Error Resume Next
        nativeMath.Remove
        Err.Clear
        On Error GoTo Failed
        leftoverLen = snapshot.Anchor.StoryLength - expectedAfterRemove
        If leftoverLen > 0 Then
            Set cleanMathRng = snapshot.Anchor.Duplicate
            cleanMathRng.SetRange snapshot.Start, snapshot.Start + leftoverLen
            cleanMathRng.Delete
        End If
        If snapshot.Anchor.StoryLength <> expectedAfterRemove Then
            Err.Raise vbObjectError + 131, , "Word did not remove the complete equation source."
        End If
        target.SetRange snapshot.Start, snapshot.Start
    End If
    target.Text = normalizedText
    Dim verify As Object
    Set verify = snapshot.Anchor.Duplicate
    verify.SetRange snapshot.Start, snapshot.Start + Len(normalizedText)
    If verify.Text <> normalizedText Then Err.Raise vbObjectError + 131, , "Word did not replace the equation."
    snapshot.Phase = "committed"
    On Error Resume Next
    verify.Font.Italic = False
    verify.Font.Position = 0
    verify.Font.Subscript = False
    verify.Font.Superscript = False
    If moveCursorAfter Then
        verify.Collapse wdCollapseEnd
        verify.Select
    End If
    On Error GoTo 0
    ReleaseWordMutation snapshot
    Exit Sub
Failed:
    FailWordMutation snapshot, Err.Number, Err.Description
End Sub

Private Function TryReplaceWordRange(ByVal target As Object, ByVal latexText As String, ByRef errorText As String, ByVal nativeMath As Object, Optional ByVal moveCursorAfter As Boolean = False) As Boolean
    On Error GoTo Failed
    ReplaceWordRangeWithLatex target, latexText, nativeMath, moveCursorAfter
    TryReplaceWordRange = True
    Exit Function
Failed:
    Dim errorNumber As Long
    errorNumber = Err.Number
    errorText = Err.Description
    If errorNumber = WORD_RECOVERY_REQUIRED Or errorNumber = NATIVE_SOURCE_CONFLICT Then Err.Raise errorNumber, , errorText
End Function

Private Sub FlushWordOMathBatch( _
    ByVal actionId As String, _
    ByRef chunkOms() As Object, _
    ByRef chunkItems() As String, _
    ByVal chunkCount As Long, _
    ByVal totalCount As Long, _
    ByRef stepCount As Long, _
    ByRef batchConverted As Long, _
    ByRef bridgeAborted As Boolean, _
    ByRef lastHttpErr As String _
)
    If chunkCount <= 0 Then Exit Sub
    Dim sources() As Object, sourceIndex As Long, original As Object, payloadSource As String, actualSig As String
    ReDim sources(0 To chunkCount - 1)
    For sourceIndex = 0 To chunkCount - 1
        Set original = chunkOms(sourceIndex).Range
        payloadSource = ExtractJsonField(chunkItems(sourceIndex), "data")
        actualSig = WordSourceSignature(CompactFlatOpc(original.WordOpenXML))
        If actualSig <> WordSourceSignature(payloadSource) Then Err.Raise NATIVE_SOURCE_CONFLICT, , "Source conflict: an equation changed before conversion."
        Set sources(sourceIndex) = CaptureWordSource(original, actualSig)
    Next sourceIndex
    Dim results() As BatchSnippetResultItem
    Dim resultCount As Long, errKind As Long, errMsg As String, callOk As Boolean
    callOk = CallBridgeSnippets(actionId, "toggle_tex", chunkItems, chunkCount, results, resultCount, errKind, errMsg)
    Dim batchIdx As Long
    For batchIdx = 0 To chunkCount - 1
        chunkItems(batchIdx) = ""
    Next batchIdx
    If Not callOk Then
        ReleaseBatchSlots chunkOms, chunkItems, chunkCount
        Erase sources
        If errKind = BRIDGE_ERR_CONNECT Then
            bridgeAborted = True
        ElseIf Len(errMsg) > 0 Then
            lastHttpErr = errMsg
            ReportClientError actionId, "", "toggle_tex", "convert_snippets_omml", errMsg, ""
        End If
        Exit Sub
    End If

    Dim applyCount As Long, idx As Long
    applyCount = chunkCount
    If resultCount < applyCount Then applyCount = resultCount
    For idx = 0 To applyCount - 1
        Set original = ValidateWordSource(sources(idx))
        If results(idx).Ok And Len(results(idx).ResultText) > 0 Then
            If TryReplaceWordOMath(chunkOms(idx), results(idx).ResultText, lastHttpErr, (totalCount <= 1)) Then batchConverted = batchConverted + 1
        ElseIf Len(results(idx).ErrorText) > 0 Then
            lastHttpErr = results(idx).ErrorText
        End If
        results(idx).ResultText = ""
        Set chunkOms(idx) = Nothing
        Set sources(idx) = Nothing
        Set original = Nothing
        stepCount = stepCount + 1
        UpdateProgressStatus m_LastStatus, stepCount, totalCount
        YieldIfNeeded m_LastYield
    Next idx
    ReleaseBatchSlots chunkOms, chunkItems, chunkCount
    Erase sources
End Sub

Private Sub FlushWordShapeBatch( _
    ByVal actionId As String, _
    ByRef chunkRanges() As Object, _
    ByRef chunkItems() As String, _
    ByVal chunkCount As Long, _
    ByVal totalCount As Long, _
    ByRef stepCount As Long, _
    ByRef batchConverted As Long, _
    ByRef bridgeAborted As Boolean, _
    ByRef lastHttpErr As String, _
    ByVal scopeRange As Object, _
    ByRef pass1Starts() As Long, _
    ByRef pass1Ends() As Long, _
    ByRef pass1Count As Long _
)
    If chunkCount <= 0 Then Exit Sub
    Dim sources() As Object, sourceIndex As Long, original As Object, payloadSource As String, actualSig As String
    ReDim sources(0 To chunkCount - 1)
    For sourceIndex = 0 To chunkCount - 1
        Set original = chunkRanges(sourceIndex)
        payloadSource = ExtractJsonField(chunkItems(sourceIndex), "data")
        actualSig = WordSourceSignature(CompactFlatOpc(original.WordOpenXML))
        If actualSig <> WordSourceSignature(payloadSource) Then Err.Raise NATIVE_SOURCE_CONFLICT, , "Source conflict: an equation changed before conversion."
        Set sources(sourceIndex) = CaptureWordSource(original, actualSig)
    Next sourceIndex
    Set original = Nothing
    payloadSource = ""
    Dim results() As BatchSnippetResultItem
    Dim resultCount As Long, errKind As Long, errMsg As String, callOk As Boolean
    callOk = CallBridgeSnippets(actionId, "toggle_tex", chunkItems, chunkCount, results, resultCount, errKind, errMsg)
    ReleaseBatchSlots chunkRanges, chunkItems, chunkCount
    If Not callOk Then
        Erase sources
        If errKind = BRIDGE_ERR_CONNECT Then
            bridgeAborted = True
        ElseIf Len(errMsg) > 0 Then
            lastHttpErr = errMsg
            ReportClientError actionId, "", "toggle_tex", "convert_snippets_shape", errMsg, ""
        End If
        Exit Sub
    End If

    Dim applyCount As Long, idx As Long, shapeRange As Object
    Dim repStart As Long, repOrigEnd As Long, beforeStoryLen As Long, afterStoryLen As Long
    applyCount = chunkCount
    If resultCount < applyCount Then applyCount = resultCount
    For idx = 0 To applyCount - 1
        If results(idx).Ok And Len(results(idx).ResultText) > 0 Then
            Set shapeRange = ValidateWordSource(sources(idx))
            TrimTrailingRangeBreaks shapeRange
            repStart = shapeRange.Start
            repOrigEnd = shapeRange.End
            beforeStoryLen = scopeRange.StoryLength
            If TryReplaceWordRange(shapeRange, "$" & results(idx).ResultText & "$", lastHttpErr, Nothing, (totalCount <= 1)) Then
                batchConverted = batchConverted + 1
                afterStoryLen = scopeRange.StoryLength
                RecordConvertedSpan pass1Starts, pass1Ends, pass1Count, repStart, repOrigEnd, repOrigEnd + (afterStoryLen - beforeStoryLen)
            End If
            Set shapeRange = Nothing
        ElseIf Len(results(idx).ErrorText) > 0 Then
            lastHttpErr = results(idx).ErrorText
        End If
        results(idx).ResultText = ""
        Set sources(idx) = Nothing
        stepCount = stepCount + 1
        UpdateProgressStatus m_LastStatus, stepCount, totalCount
        YieldIfNeeded m_LastYield
    Next idx
    Erase sources
End Sub

Private Function FindOverlappingSpanIndex( _
    ByVal candStart As Long, _
    ByVal candEnd As Long, _
    ByRef starts() As Long, _
    ByRef ends() As Long, _
    ByVal spanCount As Long _
) As Long
    Dim idx As Long
    If spanCount <= 0 Or candEnd <= candStart Then Exit Function
    For idx = 1 To spanCount
        If candStart < ends(idx) And candEnd > starts(idx) Then
            FindOverlappingSpanIndex = idx
            Exit Function
        End If
    Next idx
End Function

Private Sub RecordConvertedSpan( _
    ByRef starts() As Long, _
    ByRef ends() As Long, _
    ByRef spanCount As Long, _
    ByVal repStart As Long, _
    ByVal repOrigEnd As Long, _
    ByVal repNewEnd As Long _
)
    Dim delta As Long, idx As Long
    delta = repNewEnd - repOrigEnd
    If spanCount > 0 And delta <> 0 Then
        For idx = 1 To spanCount
            If starts(idx) >= repOrigEnd Then
                starts(idx) = starts(idx) + delta
                ends(idx) = ends(idx) + delta
            End If
        Next idx
    End If
    spanCount = spanCount + 1
    If spanCount = 1 Then
        ReDim starts(1 To 16)
        ReDim ends(1 To 16)
    ElseIf spanCount > UBound(starts) Then
        ReDim Preserve starts(1 To spanCount * 2)
        ReDim Preserve ends(1 To spanCount * 2)
    End If
    starts(spanCount) = repStart
    ends(spanCount) = repNewEnd
End Sub

' =========================================================================
' Insert / Edit Equations
' =========================================================================

Public Sub InsertEquationMacro()
    EditInNativeDesktop False
End Sub

Public Sub EditEquationMacro()
    EditInNativeDesktop True
End Sub

Public Sub BatchConverterMacro()
    On Error GoTo LaunchError
    CreateObject("WScript.Shell").Run "eqntide://open?tab=batch", 1, False
    Exit Sub
LaunchError:
    MsgBox "Please install EqnTide desktop and register its URI handler.", vbExclamation, "EqnTide"
End Sub

Private Sub EditInNativeDesktop(ByVal editExisting As Boolean)
    If Not BeginNativeAction() Then Exit Sub
    Dim actionId As String, opName As String
    actionId = NewActionId("word")
    If editExisting Then
        opName = "edit"
    Else
        opName = "insert"
    End If

    On Error GoTo EditError
    Dim target As Object, editNativeMath As Object
    Set target = Selection.Range.Duplicate
    Dim inputData As String, inputFormat As String
    inputFormat = "mathml"
    If editExisting Then
        Dim editSel As Object, editRange As Object
        Set editSel = Selection
        Set editRange = editSel.Range.Duplicate
        Dim omEditCol As Object, omEditCount As Long
        Set omEditCol = editRange.OMaths
        If omEditCol.Count = 0 Then Set omEditCol = editSel.OMaths
        omEditCount = omEditCol.Count
        If omEditCount > 0 Then Set editNativeMath = omEditCol(1)

        Dim editShapesCol As Object, editCand As Object, editEqShape As Object
        Dim editEqShapeCount As Long, editCls As Long, editCandXml As String
        Set editShapesCol = editRange.InlineShapes
        If editShapesCol.Count = 0 Then Set editShapesCol = editSel.InlineShapes
        editEqShapeCount = 0
        If editShapesCol.Count > 0 Then
            For Each editCand In editShapesCol
                editCls = QuickClassifyShape(editCand)
                If editCls = 1 Then
                    editEqShapeCount = editEqShapeCount + 1
                    If editEqShape Is Nothing Then Set editEqShape = editCand
                ElseIf editCls = 0 Then
                    editCandXml = ""
                    On Error Resume Next
                    editCandXml = editCand.Range.WordOpenXML
                    Err.Clear
                    On Error GoTo EditError
                    If IsEquationShape(editCand, editCandXml) Then
                        editEqShapeCount = editEqShapeCount + 1
                        If editEqShape Is Nothing Then Set editEqShape = editCand
                    End If
                End If
            Next editCand
        Else
            Set editCand = FindWordClickedInlineShape(editSel, editRange)
            If Not editCand Is Nothing Then
                editCls = QuickClassifyShape(editCand)
                If editCls = 1 Then
                    editEqShapeCount = 1
                    Set editEqShape = editCand
                ElseIf editCls = 0 Then
                    editCandXml = ""
                    On Error Resume Next
                    editCandXml = editCand.Range.WordOpenXML
                    Err.Clear
                    On Error GoTo EditError
                    If IsEquationShape(editCand, editCandXml) Then
                        editEqShapeCount = 1
                        Set editEqShape = editCand
                    End If
                End If
            End If
        End If

        Dim totalEditEquations As Long
        totalEditEquations = omEditCount + editEqShapeCount
        If totalEditEquations > 1 Then
            MsgBox "Multiple equations are selected. Select a single MathType or Word equation to edit.", vbInformation, "EqnTide"
            GoTo EditorActionCleanup
        ElseIf totalEditEquations = 0 Then
            MsgBox "Select a single MathType or Word equation to edit. To convert LaTeX text, use Toggle LaTeX.", vbInformation, "EqnTide"
            GoTo EditorActionCleanup
        ElseIf omEditCount = 1 Then
            Set target = editNativeMath.Range.Duplicate
            inputData = CompactFlatOpc(target.WordOpenXML)
            inputFormat = "flat_opc"
        Else
            Set target = editEqShape.Range.Duplicate
            TrimTrailingRangeBreaks target
            inputData = CompactFlatOpc(target.WordOpenXML)
            inputFormat = "flat_opc"
        End If
    End If

    Dim editorSource As Object
    Set editorSource = CaptureWordSource(target)
    Dim continuation As Variant
    continuation = CaptureContinuationFont(target, editExisting)

    Dim fontPt As Single
    fontPt = EquationFontSize(target, Not editExisting)

    ' Registered by the native NSIS installer or portable register-uri.ps1.
    CreateObject("WScript.Shell").Run "eqntide://open", 1, False
    Dim http As Object, response As String, sessionId As String
    Dim attempts As Long, openStatus As Long, openErrBody As String
    For attempts = 1 To 20
        openStatus = 0
        openErrBody = ""
        On Error Resume Next
        Set http = CreateObject("MSXML2.ServerXMLHTTP.6.0")
        http.setTimeouts 1000, 1000, 2000, 3000
        http.Open "POST", BRIDGE_ROOT & "/session/open", False
        http.setRequestHeader "Content-Type", "application/json"
        SetBridgeTokenHeader http
        http.send "{""action_id"":" & JsonEscape(actionId) & ",""source_app"":" & JsonEscape(SOURCE_APP) & ",""operation"":" & JsonEscape(opName) & ",""data"":" & JsonEscapeForFormat(inputData, inputFormat) & ",""format"":" & JsonEscape(inputFormat) & ",""target_mode"":""mathtype"",""font_pt"":" & FormatSingleInvariant(fontPt) & "}"
        response = ""
        If Err.Number = 0 Then
            openStatus = http.Status
            If openStatus = 200 Then
                response = http.responseText
            Else
                openErrBody = http.responseText
            End If
        Else
            m_CachedBridgeToken = ""
        End If
        Err.Clear
        On Error GoTo EditError
        If openStatus = 401 Or openStatus = 403 Then
            m_CachedBridgeToken = ""
        ElseIf openStatus >= 400 And openStatus < 500 Then
            Err.Raise vbObjectError + 101, , "The editor rejected the session request (HTTP " & CStr(openStatus) & "): " & Left$(openErrBody, 200)
        End If
        sessionId = ExtractJsonField(response, "session_id")
        If Len(sessionId) > 0 Then Exit For
        DoEvents
        ValidateNativeActionOwner
    Next attempts
    If Len(sessionId) = 0 Then Err.Raise vbObjectError + 101, , "The local bridge did not start."

    ' The bridge also launches/focuses the native editor for this exact session.
    Dim timeoutCount As Long
    timeoutCount = 0
    Do
        Set http = CreateObject("MSXML2.ServerXMLHTTP.6.0")
        http.setTimeouts 1000, 1000, 2000, 3000
        http.Open "GET", BRIDGE_ROOT & "/session/" & sessionId & "/wait?timeout=1", False
        SetBridgeTokenHeader http
        http.send
        If http.Status <> 200 Then Err.Raise vbObjectError + 102, , "The editing session is no longer available."
        response = http.responseText
        Dim state As String
        state = ExtractJsonField(response, "status")
        If state = "cancelled" Then GoTo EditorActionCleanup
        If state = "ready" Then
            Dim flatOpc As String
            flatOpc = ExtractJsonField(response, "flat_opc")
            If Len(flatOpc) = 0 Then Err.Raise vbObjectError + 103, , "The editor returned an empty result."
            Set target = ValidateWordSource(editorSource)
            InsertFlatOpcInline target, flatOpc, True, continuation, editNativeMath
            flatOpc = ""
            AcknowledgeBridgeSession sessionId
            GoTo EditorActionCleanup
        End If
        If state <> "timeout" And state <> "waiting" Then
            Err.Raise vbObjectError + 102, , "The editing session returned an invalid status."
        End If
        timeoutCount = timeoutCount + 1
        If timeoutCount >= 30 Then
            timeoutCount = 0
            Dim probeHttp As Object, probeState As String
            Set probeHttp = CreateObject("MSXML2.ServerXMLHTTP.6.0")
            probeHttp.setTimeouts 1000, 1000, 2000, 3000
            probeHttp.Open "GET", BRIDGE_ROOT & "/session/" & sessionId, False
            SetBridgeTokenHeader probeHttp
            probeHttp.send
            If probeHttp.Status <> 200 Then Err.Raise vbObjectError + 102, , "The editing session expired."
            probeState = ExtractJsonField(probeHttp.responseText, "state")
            If probeState = "cancelled" Then GoTo EditorActionCleanup
            If probeState <> "waiting" And probeState <> "ready" Then
                Err.Raise vbObjectError + 102, , "The editing session snapshot is invalid."
            End If
        End If
        DoEvents
        ValidateNativeActionOwner
    Loop
EditError:
    Dim message As String, errNum As Long
    errNum = Err.Number
    message = Err.Description
    If Len(message) = 0 Then message = "VBA Error " & CStr(errNum)
    On Error GoTo -1
    On Error Resume Next
    If Len(sessionId) > 0 Then
        Dim cancelHttp As Object
        Set cancelHttp = CreateObject("MSXML2.ServerXMLHTTP.6.0")
        cancelHttp.setTimeouts 500, 500, 1000, 1500
        cancelHttp.Open "POST", BRIDGE_ROOT & "/session/" & sessionId & "/cancel", False
        cancelHttp.setRequestHeader "Content-Type", "application/json"
        SetBridgeTokenHeader cancelHttp
        cancelHttp.send "{}"
    End If
    On Error GoTo 0
    ReportClientError actionId, sessionId, opName, "native_edit", message, Left$(inputData, 200)
    If editExisting Then
        MsgBox "Failed to edit equation: " & message, vbExclamation, "EqnTide"
    Else
        MsgBox "Failed to insert equation: " & message, vbExclamation, "EqnTide"
    End If
EditorActionCleanup:
    EndNativeAction

End Sub

Private Sub AcknowledgeBridgeSession(ByVal sessionId As String)
    If Len(sessionId) = 0 Then Exit Sub
    On Error Resume Next
    Dim ackHttp As Object
    Set ackHttp = CreateObject("MSXML2.ServerXMLHTTP.6.0")
    ackHttp.setTimeouts 500, 500, 1000, 1500
    ackHttp.Open "POST", BRIDGE_ROOT & "/session/" & sessionId & "/ack", False
    ackHttp.setRequestHeader "Content-Type", "application/json"
    SetBridgeTokenHeader ackHttp
    ackHttp.send "{}"
    On Error GoTo 0
End Sub

' =========================================================================
' Helper Functions
' =========================================================================

Private Sub YieldIfNeeded(ByRef lastYield As Double)
    Dim nowT As Double
    nowT = Timer
    If nowT < lastYield Or (nowT - lastYield) >= 0.15 Then
        DoEvents
        ValidateNativeActionOwner
        lastYield = Timer
    End If
End Sub

Private Sub UpdateProgressStatus(ByRef lastStatus As Double, ByVal doneCount As Long, ByVal totalCount As Long)
    Dim nowT As Double
    nowT = Timer
    If nowT < lastStatus Or (nowT - lastStatus) >= 0.25 Then
        On Error Resume Next
        If totalCount > 0 Then
            Application.StatusBar = "EqnTide: Converting equations (" & doneCount & " / " & totalCount & ")..."
        Else
            Application.StatusBar = "EqnTide: Scanning equations (" & doneCount & ")..."
        End If
        On Error GoTo 0
        lastStatus = Timer
    End If
End Sub

Private Sub TrimTrailingRangeBreaks(ByVal target As Object)
    Dim tail As Object
    Set tail = target.Duplicate
    Dim inMath As Long
    Do While target.End > target.Start
        If target.End - target.Start >= 2 Then
            tail.SetRange target.End - 2, target.End
            If tail.Text = vbCr & Chr$(7) Then
                target.End = target.End - 2
                GoTo ContinueTrim
            End If
        End If
        tail.SetRange target.End - 1, target.End
        If tail.Text <> vbCr And tail.Text <> vbLf And tail.Text <> Chr$(7) Then Exit Do
        ' Word represents internal OMML structure delimiters as vbCr inside OMath.Range.
        inMath = 0
        On Error Resume Next
        inMath = tail.OMaths.Count
        Err.Clear
        On Error GoTo 0
        If inMath > 0 Then Exit Do
        target.End = target.End - 1
ContinueTrim:
    Loop
End Sub

Private Function InlineShapeFromField(ByVal fld As Object) As Object
    If fld Is Nothing Then Exit Function
    On Error Resume Next
    Set InlineShapeFromField = fld.InlineShape
    If Not InlineShapeFromField Is Nothing Then Exit Function
    Err.Clear
    If Not fld.Result Is Nothing Then
        If fld.Result.InlineShapes.Count > 0 Then
            Set InlineShapeFromField = fld.Result.InlineShapes(1)
        End If
    End If
    Err.Clear
End Function

Private Function FindWordClickedInlineShape(ByVal sel As Object, ByVal scope As Object) As Object
    On Error Resume Next
    Dim fld As Object, cand As Object
    If Not sel Is Nothing Then
        If sel.Fields.Count > 0 Then
            For Each fld In sel.Fields
                Set cand = InlineShapeFromField(fld)
                If Not cand Is Nothing Then
                    Set FindWordClickedInlineShape = cand
                    Exit Function
                End If
            Next fld
        End If
    End If
    Err.Clear
    If Not scope Is Nothing Then
        If scope.Fields.Count > 0 Then
            For Each fld In scope.Fields
                Set cand = InlineShapeFromField(fld)
                If Not cand Is Nothing Then
                    Set FindWordClickedInlineShape = cand
                    Exit Function
                End If
            Next fld
        End If
    End If
    Err.Clear
    Dim selType As Long
    selType = 0
    If Not sel Is Nothing Then selType = sel.Type
    Err.Clear
    Dim selRng As Object, paraRng As Object, selStart As Long, selEnd As Long, selText As String
    Set selRng = sel.Range.Duplicate
    selStart = selRng.Start
    selEnd = selRng.End
    selText = selRng.Text
    Err.Clear
    If selType <> wdSelectionInlineShape Then
        If selEnd <= selStart Or (selEnd - selStart) > 2 Then Exit Function
        If InStr(1, selText, Chr$(1), vbBinaryCompare) = 0 And InStr(1, selText, Chr$(19), vbBinaryCompare) = 0 And InStr(1, selText, Chr$(21), vbBinaryCompare) = 0 Then Exit Function
    End If
    Set paraRng = selRng.Paragraphs(1).Range.Duplicate
    Err.Clear
    If paraRng Is Nothing Then Exit Function

    If selEnd > selStart Then
        For Each cand In paraRng.InlineShapes
            If cand.Range.Start < selEnd And cand.Range.End > selStart Then
                Set FindWordClickedInlineShape = cand
                Exit Function
            End If
        Next cand
    End If
    Err.Clear
    For Each cand In paraRng.InlineShapes
        If cand.Range.Start = selStart Then
            Set FindWordClickedInlineShape = cand
            Exit Function
        End If
    Next cand
    Err.Clear
    For Each cand In paraRng.InlineShapes
        If cand.Range.Start <= selStart And cand.Range.End >= selStart Then
            Set FindWordClickedInlineShape = cand
            Exit Function
        End If
    Next cand
    Err.Clear
    For Each fld In paraRng.Fields
        If fld.Code.Start <= selEnd And fld.Result.End >= selStart Then
            Set cand = InlineShapeFromField(fld)
            If Not cand Is Nothing Then
                Set FindWordClickedInlineShape = cand
                Exit Function
            End If
        End If
    Next fld
    Err.Clear
    If sel.ShapeRange.Count = 1 Then
        If sel.ShapeRange(1).Anchor.InlineShapes.Count > 0 Then
            Set FindWordClickedInlineShape = sel.ShapeRange(1).Anchor.InlineShapes(1)
            Exit Function
        End If
    End If
    Err.Clear
End Function

' Returns 1 if definitely an equation, -1 if definitely NOT an equation, 0 if XML check is needed.
Private Function QuickClassifyShape(ByVal shape As Object) As Long
    Dim altText As String
    altText = ""
    On Error Resume Next
    altText = shape.AlternativeText
    If Err.Number = 0 And altText = "EqnTide equation" Then
        QuickClassifyShape = 1
        Exit Function
    End If
    Err.Clear
    Dim st As Long
    st = 0
    st = shape.Type
    If st = wdInlineShapeEmbeddedOLEObject Or st = wdInlineShapeLinkedOLEObject Then
        Dim progId As String
        progId = ""
        progId = LCase$(shape.OLEFormat.ProgID)
        If Len(progId) > 0 Then
            If progId Like "equation.*" Or progId Like "mathtype*" Then
                QuickClassifyShape = 1
            Else
                QuickClassifyShape = -1
            End If
            Exit Function
        End If
        QuickClassifyShape = 0
        Exit Function
    End If
    If st = wdInlineShapePicture Or st = wdInlineShapeLinkedPicture Then
        QuickClassifyShape = 0
        Exit Function
    End If
    If st > 0 Then
        QuickClassifyShape = -1
    Else
        QuickClassifyShape = 0
    End If
    On Error GoTo 0
End Function

Private Function IsBloatedFlatOpcPart(ByVal lowerPartName As String) As Boolean
    If Len(lowerPartName) = 0 Then Exit Function
    Select Case lowerPartName
        Case "/word/styles.xml", "/word/styleswitheffects.xml", "/word/numbering.xml", _
             "/word/fonttable.xml", "/word/settings.xml", "/word/websettings.xml"
            IsBloatedFlatOpcPart = True
            Exit Function
    End Select
    If Left$(lowerPartName, 12) = "/word/theme/" _
        Or Left$(lowerPartName, 10) = "/docprops/" _
        Or Left$(lowerPartName, 11) = "/customxml/" Then
        IsBloatedFlatOpcPart = True
    End If
End Function

Private Function CompactFlatOpc(ByRef xml As String) As String
    If Len(xml) < 16384 Then
        CompactFlatOpc = xml
        Exit Function
    End If
    Dim firstPart As Long
    firstPart = InStr(1, xml, "<pkg:part ", vbBinaryCompare)
    If firstPart = 0 Then
        CompactFlatOpc = xml
        Exit Function
    End If

    Dim partStarts() As Long, partLengths() As Long
    Dim cap As Long, cnt As Long, skippedAny As Boolean
    cap = 16
    ReDim partStarts(0 To cap - 1)
    ReDim partLengths(0 To cap - 1)
    partStarts(0) = 1
    partLengths(0) = firstPart - 1
    cnt = 1
    skippedAny = False

    Dim pos As Long, tagEnd As Long, partEnd As Long, tailPos As Long
    Dim partName As String, nameStart As Long, nameEnd As Long, headerText As String
    pos = firstPart
    tailPos = firstPart
    Do While pos > 0
        tagEnd = InStr(pos, xml, ">", vbBinaryCompare)
        If tagEnd = 0 Then
            CompactFlatOpc = xml
            Exit Function
        End If
        If Mid$(xml, tagEnd - 1, 1) = "/" Then
            partEnd = tagEnd + 1
        Else
            partEnd = InStr(tagEnd + 1, xml, "</pkg:part>", vbBinaryCompare)
            If partEnd = 0 Then
                CompactFlatOpc = xml
                Exit Function
            End If
            partEnd = partEnd + 11
        End If

        headerText = Mid$(xml, pos, tagEnd - pos + 1)
        partName = ""
        nameStart = InStr(1, headerText, "pkg:name=""", vbBinaryCompare)
        If nameStart = 0 Then nameStart = InStr(1, headerText, "name=""", vbBinaryCompare)
        If nameStart > 0 Then
            nameStart = InStr(nameStart, headerText, """", vbBinaryCompare) + 1
            nameEnd = InStr(nameStart, headerText, """", vbBinaryCompare)
            If nameEnd > nameStart Then
                partName = LCase$(Mid$(headerText, nameStart, nameEnd - nameStart))
                If Left$(partName, 1) <> "/" Then partName = "/" & partName
            End If
        End If

        If IsBloatedFlatOpcPart(partName) Then
            skippedAny = True
        Else
            If cnt >= cap Then
                cap = cap * 2
                ReDim Preserve partStarts(0 To cap - 1)
                ReDim Preserve partLengths(0 To cap - 1)
            End If
            partStarts(cnt) = pos
            partLengths(cnt) = partEnd - pos
            cnt = cnt + 1
        End If

        tailPos = partEnd
        pos = InStr(partEnd, xml, "<pkg:part ", vbBinaryCompare)
    Loop

    If Not skippedAny Then
        CompactFlatOpc = xml
        Exit Function
    End If

    If tailPos <= Len(xml) Then
        If cnt >= cap Then
            cap = cap + 1
            ReDim Preserve partStarts(0 To cap - 1)
            ReDim Preserve partLengths(0 To cap - 1)
        End If
        partStarts(cnt) = tailPos
        partLengths(cnt) = Len(xml) - tailPos + 1
        cnt = cnt + 1
    End If

    Dim parts() As String, partIndex As Long
    ReDim parts(0 To cnt - 1)
    For partIndex = 0 To cnt - 1
        parts(partIndex) = Mid$(xml, partStarts(partIndex), partLengths(partIndex))
    Next partIndex
    CompactFlatOpc = Join(parts, "")
End Function

' Choose equation rendering size independently of the continuation caret font.
Private Function EquationFontSize(ByVal target As Object, Optional ByVal preferLeft As Boolean = False) As Single
    Dim fontPt As Single
    fontPt = 0
    On Error Resume Next
    fontPt = target.Font.Size
    If preferLeft And target.Start = target.End Then
        Dim paragraphStart As Long
        paragraphStart = target.Paragraphs(1).Range.Start
        If target.Start > paragraphStart Then
            Dim leftRange As Object
            Set leftRange = target.Duplicate
            leftRange.SetRange target.Start - 1, target.Start
            If leftRange.InlineShapes.Count = 0 And leftRange.OMaths.Count = 0 _
                And leftRange.Fields.Count = 0 And leftRange.Text <> ChrW(&H200C) Then
                Dim leftSize As Single
                leftSize = leftRange.Font.Size
                If leftSize >= 1 And leftSize <= 200 Then fontPt = leftSize
            Else
                Dim adjacentFont As Variant
                adjacentFont = CaptureContinuationFont(target, True)
                If Not IsEmpty(adjacentFont(1)) Then fontPt = adjacentFont(1)
            End If
        Else
            ' At paragraph start, preserve an explicit typing size if available.
            fontPt = Selection.Font.Size
        End If
    End If
    If fontPt < 1 Or fontPt > 200 Then fontPt = Selection.Font.Size
    If fontPt < 1 Or fontPt > 200 Then fontPt = 12
    On Error GoTo 0
    EquationFontSize = fontPt
End Function

' Copy scalar font values before importing XML; never keep a live Font snapshot.
Private Function CaptureContinuationFont(ByVal target As Object, ByVal editing As Boolean) As Variant
    Dim values As Variant
    values = Array(Empty, Empty, Empty, Empty)
    Dim fontSource As Object
    On Error Resume Next
    If editing Then
        Dim paragraphRange As Object
        Set paragraphRange = target.Paragraphs(1).Range
        Dim candidate As Object
        Dim direction As Long, offset As Long
        For direction = -1 To 1 Step 2
            If direction = -1 Then
                offset = target.Start - 1
            Else
                offset = target.End
            End If
            Do While offset >= paragraphRange.Start And offset < paragraphRange.End
                Set candidate = target.Duplicate
                candidate.SetRange offset, offset + 1
                If candidate.Fields.Count > 0 Then
                    Dim nextOffset As Long
                    If direction = -1 Then
                        nextOffset = candidate.Fields(1).Code.Start - 2
                        If nextOffset >= offset Then nextOffset = offset - 1
                    Else
                        nextOffset = candidate.Fields(1).Result.End + 1
                        If nextOffset <= offset Then nextOffset = offset + 1
                    End If
                    offset = nextOffset
                Else
                    Dim character As String
                    character = candidate.Text
                    If Len(character) > 0 And character <> vbCr And character <> vbLf _
                        And character <> Chr(7) And character <> ChrW(&H200C) _
                        And character <> Chr(1) And character <> Chr(19) _
                        And character <> Chr(20) And character <> Chr(21) Then
                        If candidate.InlineShapes.Count = 0 And candidate.OMaths.Count = 0 Then
                            Set fontSource = candidate.Font
                            Exit Do
                        End If
                    End If
                    offset = offset + direction
                End If
            Loop
            If Not fontSource Is Nothing Then Exit For
        Next direction
        If fontSource Is Nothing Then Set fontSource = paragraphRange.Style.Font
    Else
        Set fontSource = target.Font
        If Selection.Start = Selection.End And Selection.Start = target.Start And Selection.End = target.End Then
            If Selection.Range.InStory(target) Then Set fontSource = Selection.Font
        End If
    End If
    Err.Clear
    Dim value As Variant
    value = Empty
    value = fontSource.Name
    If VarType(value) = vbString Then
        If Len(value) > 0 Then values(0) = value
    End If
    value = Empty
    value = fontSource.Size
    If IsNumeric(value) And Not IsEmpty(value) Then
        If value >= 1 And value <= 200 Then values(1) = value
    End If
    value = Empty
    value = fontSource.Bold
    If Not IsEmpty(value) Then
        If value = 0 Or value = -1 Then values(2) = value
    End If
    value = Empty
    value = fontSource.Italic
    If Not IsEmpty(value) Then
        If value = 0 Or value = -1 Then values(3) = value
    End If
    On Error GoTo 0
    CaptureContinuationFont = values
End Function

Private Sub RestoreContinuationFont(ByVal values As Variant)
    On Error Resume Next
    If Selection.Start <> Selection.End Then Exit Sub
    If Not IsEmpty(values(0)) Then Selection.Font.Name = values(0)
    If Not IsEmpty(values(1)) Then Selection.Font.Size = values(1)
    If Not IsEmpty(values(2)) Then Selection.Font.Bold = values(2)
    If Not IsEmpty(values(3)) Then Selection.Font.Italic = values(3)
    Selection.Font.Position = 0
    Selection.Font.Subscript = False
    Selection.Font.Superscript = False
    On Error GoTo 0
End Sub

Private Function WordStorySupportsFlatOpcInsert(ByVal target As Object) As Boolean
    On Error GoTo Unsupported
    Dim storyKind As Long
    storyKind = CLng(target.StoryType)
    ' Word rejects Flat OPC InsertXML in footnotes (2), endnotes (3), comments (4),
    ' text frames (5), and separator stories (12-17). Main text (1) and headers/footers (6-11) are supported.
    WordStorySupportsFlatOpcInsert = (storyKind = 1 Or (storyKind >= 6 And storyKind <= 11))
    Exit Function
Unsupported:
    WordStorySupportsFlatOpcInsert = False
End Function

Private Sub InsertFlatOpcInline(ByVal target As Object, ByVal flatOpc As String, ByVal moveCursorAfter As Boolean, Optional ByVal continuation As Variant, Optional ByVal nativeMath As Object = Nothing)
    If Not WordStorySupportsFlatOpcInsert(target) Then
        Err.Raise vbObjectError + 134, , "Word does not support inserting equation XML in footnotes, endnotes, comments, or text boxes."
    End If
    If IsMissing(continuation) Then continuation = CaptureContinuationFont(target, False)
    If nativeMath Is Nothing Then TrimTrailingRangeBreaks target
    ValidateWordPackage flatOpc
    Dim snapshot As WordMutationSnapshot
    CaptureWordMutation target, snapshot
    On Error GoTo Failed
    Dim tail As Object
    Set tail = target.Duplicate

    Dim insertPos As Long
    insertPos = target.Start
    Dim replaced As Long
    replaced = target.End - insertPos
    Dim originalEnd As Long
    originalEnd = target.StoryLength
    Dim suffixLen As Long
    suffixLen = 32
    If target.End + suffixLen > originalEnd Then suffixLen = originalEnd - target.End
    Dim suffix As String
    If suffixLen > 0 Then
        tail.SetRange target.End, target.End + suffixLen
        suffix = tail.Text
    Else
        suffix = ""
    End If

    snapshot.Phase = "mutating"
    If Not nativeMath Is Nothing Then
        Dim expectedMathEnd As Long, remMathLen As Long, remMathRng As Object, insertRng As Object
        Dim mathStoryType As Long
        mathStoryType = 0
        On Error Resume Next
        mathStoryType = snapshot.Anchor.StoryType
        Err.Clear
        On Error GoTo Failed
        expectedMathEnd = originalEnd - replaced
        On Error Resume Next
        nativeMath.Remove
        Err.Clear
        On Error GoTo Failed
        If mathStoryType = 1 Then
            Set insertRng = snapshot.Anchor.Document.Range(insertPos, insertPos)
        Else
            Set insertRng = snapshot.Anchor.Duplicate
            insertRng.SetRange insertPos, insertPos
        End If
        remMathLen = insertRng.StoryLength - expectedMathEnd
        If remMathLen > 0 Then
            Set remMathRng = insertRng.Duplicate
            remMathRng.SetRange insertPos, insertPos + remMathLen
            remMathRng.Delete
        End If
        insertRng.SetRange insertPos, insertPos
        Set target = insertRng
    End If
    target.InsertXML flatOpc

    Dim newEnd As Long
    newEnd = target.StoryLength
    Dim insertedEnd As Long
    insertedEnd = insertPos + newEnd - originalEnd + replaced
    If insertedEnd <= insertPos Or insertedEnd > newEnd Then Err.Raise vbObjectError + 132, , "Word did not insert the equation."
    If WordMutationIntact(snapshot) Then
        Dim replacementCore As String, sourceCore As String
        replacementCore = WordEquationCoreSignature(flatOpc)
        sourceCore = WordEquationCoreSignature(snapshot.SourceXml)
        If Len(sourceCore) = 0 Or replacementCore <> sourceCore Then Err.Raise vbObjectError + 132, , "Word did not replace the source."
    End If

    If insertedEnd > insertPos And insertedEnd <= newEnd Then
        Dim verifyLen As Long
        verifyLen = suffixLen
        Dim actualSuffix As String
        If verifyLen > 0 And insertedEnd + verifyLen <= newEnd Then
            tail.SetRange insertedEnd, insertedEnd + verifyLen
            actualSuffix = tail.Text
        ElseIf verifyLen = 0 Then
            actualSuffix = ""
        Else
            actualSuffix = vbNullString
        End If
        If actualSuffix = suffix Then
            Dim breaks As Long
            Dim ch As String
            For breaks = 1 To 2
                If insertedEnd <= insertPos Then Exit For
                tail.SetRange insertedEnd - 1, insertedEnd
                If tail.OMaths.Count > 0 Then Exit For
                ch = tail.Text
                If ch <> vbCr And ch <> vbLf Then Exit For
                tail.Delete
                insertedEnd = insertedEnd - 1
            Next breaks
        End If
    End If

    snapshot.Phase = "committed"
    ReleaseWordMutation snapshot
    ' Persist the prose font on OLE runs for navigation back to the equation.
    On Error Resume Next
    Dim importedRange As Object, importedShape As Object
    Set importedRange = target.Duplicate
    importedRange.SetRange insertPos, insertedEnd
    For Each importedShape In importedRange.InlineShapes
        If Not IsEmpty(continuation(0)) Then importedShape.Range.Font.Name = continuation(0)
        If Not IsEmpty(continuation(1)) Then importedShape.Range.Font.Size = continuation(1)
        If Not IsEmpty(continuation(2)) Then importedShape.Range.Font.Bold = continuation(2)
        If Not IsEmpty(continuation(3)) Then importedShape.Range.Font.Italic = continuation(3)
    Next importedShape
    On Error GoTo 0

    If moveCursorAfter And insertedEnd >= insertPos Then
        Dim afterRng As Object
        On Error Resume Next
        Set afterRng = target.Duplicate
        afterRng.SetRange insertedEnd, insertedEnd
        afterRng.Select
        If Err.Number = 0 Then
            If Selection.Start = insertedEnd And Selection.End = insertedEnd Then
                If Selection.Range.InStory(afterRng) Then RestoreContinuationFont continuation
            End If
        End If
        On Error GoTo 0
    End If
    Exit Sub
Failed:
    FailWordMutation snapshot, Err.Number, Err.Description
End Sub

Private Function TryInsertWordPackage(ByVal target As Object, ByVal flatOpc As String, ByVal moveCursorAfter As Boolean, ByRef errorText As String) As Boolean
    On Error GoTo Failed
    InsertFlatOpcInline target, flatOpc, moveCursorAfter
    TryInsertWordPackage = True
    Exit Function
Failed:
    Dim errorNumber As Long
    errorNumber = Err.Number
    errorText = Err.Description
    If errorNumber = WORD_RECOVERY_REQUIRED Or errorNumber = NATIVE_SOURCE_CONFLICT Then Err.Raise errorNumber, , errorText
End Function

Private Function CaptureWordSource(ByVal target As Object, Optional ByVal precomputedSignature As String = "") As Object
    ValidateNativeActionOwner
    Dim source As Object
    Set source = CreateObject("Scripting.Dictionary")
    Set source("Range") = target.Duplicate
    Set source("Story") = target.Duplicate
    source("Text") = target.Text
    If Len(precomputedSignature) > 0 Then
        source("Signature") = precomputedSignature
    Else
        source("Signature") = WordSourceSignature(target.WordOpenXML)
    End If
    source("StoryLength") = target.StoryLength
    Set CaptureWordSource = source
End Function

Private Function ValidateWordSource(ByVal source As Object) As Object
    On Error GoTo Changed
    ValidateNativeActionOwner
    Dim target As Object
    Set target = source("Range")
    If Not (target.Document Is m_ActionOwner) Then GoTo Changed
    If Not target.InStory(source("Story")) Then GoTo Changed
    If target.Text <> source("Text") Then GoTo Changed
    If WordSourceSignature(target.WordOpenXML) <> source("Signature") Then GoTo Changed
    If Len(source("Text")) = 0 And target.StoryLength <> source("StoryLength") Then GoTo Changed
    Set ValidateWordSource = target
    Exit Function
Changed:
    Err.Raise NATIVE_SOURCE_CONFLICT, , "Source conflict: the original Word target changed or became unavailable. Start a new action."
End Function

Private Sub CaptureWordMutation(ByVal target As Object, ByRef snapshot As WordMutationSnapshot)
    ValidateNativeActionOwner
    If target.Document.ReadOnly Then Err.Raise vbObjectError + 133, , "The source document is read-only."
    Set snapshot.Anchor = target.Duplicate
    snapshot.Start = target.Start
    snapshot.Finish = target.End
    snapshot.StoryLength = target.StoryLength
    If snapshot.Start < 0 Or snapshot.Finish < snapshot.Start Or snapshot.Finish > snapshot.StoryLength Then
        Err.Raise vbObjectError + 133, , "Invalid source range."
    End If
    Dim probe As Object, boundary As Long
    Set probe = target.Duplicate
    probe.WholeStory
    If Not target.InStory(probe) Then Err.Raise vbObjectError + 133, , "The source story is unavailable."
    snapshot.SourceText = target.Text
    If snapshot.Finish > snapshot.Start Then
        snapshot.SourceXml = CompactFlatOpc(target.WordOpenXML)
        If Len(snapshot.SourceXml) = 0 Then Err.Raise vbObjectError + 133, , "Word could not capture rich source content."
        snapshot.Signature = WordSourceSignature(snapshot.SourceXml)
    Else
        snapshot.SourceXml = ""
        snapshot.Signature = ""
    End If
    boundary = snapshot.Start - 32
    If boundary < 0 Then boundary = 0
    snapshot.PrefixSpan = snapshot.Start - boundary
    probe.SetRange boundary, snapshot.Start
    snapshot.Prefix = probe.Text
    boundary = snapshot.Finish + 32
    If boundary > snapshot.StoryLength Then boundary = snapshot.StoryLength
    snapshot.SuffixSpan = boundary - snapshot.Finish
    probe.SetRange snapshot.Finish, boundary
    snapshot.Suffix = probe.Text
    snapshot.Phase = "prepared"
End Sub

Private Function IsPlainTextWordSourceXml(ByRef xml As String) As Boolean
    If Len(xml) = 0 Then Exit Function
    If InStr(1, xml, "<m:oMath", vbTextCompare) > 0 Then Exit Function
    If InStr(1, xml, "<w:object", vbTextCompare) > 0 Then Exit Function
    If InStr(1, xml, "<w:drawing", vbTextCompare) > 0 Then Exit Function
    If InStr(1, xml, "<w:pict", vbTextCompare) > 0 Then Exit Function
    If InStr(1, xml, "<v:shape", vbTextCompare) > 0 Then Exit Function
    If InStr(1, xml, "<v:imagedata", vbTextCompare) > 0 Then Exit Function
    IsPlainTextWordSourceXml = True
End Function

Private Function WordMutationIntact(ByRef snapshot As WordMutationSnapshot) As Boolean
    On Error GoTo Unavailable
    If snapshot.Anchor.StoryLength <> snapshot.StoryLength Then Exit Function
    Dim probe As Object
    Set probe = snapshot.Anchor.Duplicate
    If snapshot.Finish = snapshot.Start Then
        probe.SetRange snapshot.Start - snapshot.PrefixSpan, snapshot.Start
        If probe.Text <> snapshot.Prefix Then Exit Function
        probe.SetRange snapshot.Finish, snapshot.Finish + snapshot.SuffixSpan
        WordMutationIntact = (probe.Text = snapshot.Suffix)
        Exit Function
    End If
    probe.SetRange snapshot.Start, snapshot.Finish
    If probe.Text <> snapshot.SourceText Then Exit Function
    WordMutationIntact = (WordSourceSignature(probe.WordOpenXML) = snapshot.Signature)
Unavailable:
End Function

Private Function RestoreWordMutation(ByRef snapshot As WordMutationSnapshot) As Boolean
    On Error GoTo Unavailable
    If WordMutationIntact(snapshot) Then
        RestoreWordMutation = True
        Exit Function
    End If
    Dim probe As Object, changedEnd As Long, currentEnd As Long, boundary As Long
    Set probe = snapshot.Anchor.Duplicate
    currentEnd = probe.StoryLength
    changedEnd = snapshot.Finish + currentEnd - snapshot.StoryLength
    If changedEnd < snapshot.Start Or changedEnd > currentEnd Then Exit Function
    boundary = snapshot.Start - snapshot.PrefixSpan
    If boundary < 0 Then Exit Function
    probe.SetRange boundary, snapshot.Start
    If probe.Text <> snapshot.Prefix Then Exit Function
    boundary = changedEnd + snapshot.SuffixSpan
    If boundary > currentEnd Then Exit Function
    probe.SetRange changedEnd, boundary
    If probe.Text <> snapshot.Suffix Then Exit Function
    probe.SetRange snapshot.Start, changedEnd
    snapshot.Phase = "recovering"
    On Error Resume Next
    Dim xmlRestoreErr As Long
    xmlRestoreErr = 0
    If snapshot.Finish = snapshot.Start Then
        If changedEnd > snapshot.Start Then probe.Delete
    Else
        probe.InsertXML snapshot.SourceXml
        xmlRestoreErr = Err.Number
        If xmlRestoreErr <> 0 And Len(snapshot.SourceText) > 0 And IsPlainTextWordSourceXml(snapshot.SourceXml) Then
            Err.Clear
            probe.SetRange snapshot.Start, changedEnd
            probe.Text = snapshot.SourceText
            If Err.Number = 0 Then
                probe.SetRange snapshot.Start, snapshot.Finish
                If probe.Text = snapshot.SourceText Then
                    On Error GoTo Unavailable
                    RestoreWordMutation = True
                    Exit Function
                End If
            End If
        End If
    End If
    Err.Clear
    On Error GoTo Unavailable
    If snapshot.Finish > snapshot.Start Then
        Dim added As Long, expectedEnd As Long, extra As String
        added = probe.StoryLength - snapshot.StoryLength
        expectedEnd = snapshot.Finish
        If added > 0 And added <= 2 And expectedEnd + added + snapshot.SuffixSpan <= probe.StoryLength Then
            probe.SetRange snapshot.Start, expectedEnd
            If probe.Text = snapshot.SourceText Then
                probe.SetRange expectedEnd, expectedEnd + added
                extra = Replace$(Replace$(probe.Text, vbCr, ""), vbLf, "")
                If Len(extra) = 0 Then
                    probe.SetRange expectedEnd + added, expectedEnd + added + snapshot.SuffixSpan
                    If probe.Text = snapshot.Suffix Then
                        probe.SetRange expectedEnd, expectedEnd + added
                        probe.Delete
                    End If
                End If
            End If
        End If
    End If
    RestoreWordMutation = WordMutationIntact(snapshot)
Unavailable:
End Function

Private Sub ReleaseWordMutation(ByRef snapshot As WordMutationSnapshot)
    snapshot.SourceXml = ""
    snapshot.SourceText = ""
    snapshot.Signature = ""
    snapshot.Prefix = ""
    snapshot.PrefixSpan = 0
    snapshot.Suffix = ""
    snapshot.SuffixSpan = 0
    Set snapshot.Anchor = Nothing
End Sub

Private Sub FailWordMutation(ByRef snapshot As WordMutationSnapshot, ByVal errorNumber As Long, ByVal errorText As String)
    Dim restored As Boolean, targetStart As Long
    targetStart = snapshot.Start
    restored = RestoreWordMutation(snapshot)
    If restored Then
        snapshot.Phase = "restored"
    Else
        snapshot.Phase = "recovery_required"
    End If
    Dim recoveryInfo As String
    If Not restored And Len(snapshot.SourceXml) > 0 Then recoveryInfo = SaveRecoveryPayload(snapshot.SourceXml, ".xml")
    ReleaseWordMutation snapshot
    If Not restored Then Err.Raise WORD_RECOVERY_REQUIRED, , "Recovery required at " & targetStart & ". " & errorText & recoveryInfo
    Err.Raise errorNumber, , errorText
End Sub

Private Function SaveRecoveryPayload(ByRef payload As String, ByVal extension As String) As String
    ' Deliberate recovery output belongs to the user; never include it in diagnostics.
    On Error GoTo Unavailable
    Dim files As Object, stream As Object, recoveryPath As String
    Set files = CreateObject("Scripting.FileSystemObject")
    recoveryPath = files.BuildPath(files.GetSpecialFolder(2), "EqnTide-recovery-" & files.GetTempName & extension)
    Set stream = CreateObject("ADODB.Stream")
    stream.Type = 2
    stream.Charset = "utf-8"
    stream.Open
    stream.WriteText payload
    stream.SaveToFile recoveryPath, 1
    stream.Close
    SaveRecoveryPayload = " Recovery source saved to: " & recoveryPath & ". Keep this file until recovery is verified, then delete it."
    Exit Function
Unavailable:
    On Error GoTo -1
    On Error Resume Next
    If Not stream Is Nothing Then
        If stream.State <> 0 Then stream.Close
    End If
    SaveRecoveryPayload = " Recovery export failed. Keep this document open and save a separate copy for inspection."
End Function

Private Function LoadWordXml(ByVal xml As String) As Object
    Dim tree As Object
    Set tree = CreateObject("MSXML2.DOMDocument.6.0")
    tree.async = False
    tree.resolveExternals = False
    tree.validateOnParse = False
    If Not tree.LoadXML(xml) Then Err.Raise vbObjectError + 134, , "Invalid source or replacement XML."
    Set LoadWordXml = tree
End Function

Private Sub ValidateWordPackage(ByVal xml As String)
    Dim tree As Object, equation As Object
    Set tree = LoadWordXml(xml)
    If tree.documentElement.baseName <> "package" Then Err.Raise vbObjectError + 134, , "A Flat OPC package is required."
    Set equation = tree.SelectSingleNode("//*[local-name()='oMath' or local-name()='OLEObject']")
    If equation Is Nothing Then Err.Raise vbObjectError + 134, , "The replacement contains no supported equation."
End Sub

Private Function WordXmlAttribute(ByVal node As Object, ByVal name As String) As String
    Dim xmlAttribute As Object
    For Each xmlAttribute In node.Attributes
        If xmlAttribute.baseName = name Then
            WordXmlAttribute = xmlAttribute.Text
            Exit Function
        End If
    Next xmlAttribute
End Function

Private Function ResolveWordPartTarget(ByVal target As String) As String
    If Left$(target, 1) <> "/" Then target = "/word/" & target
    Dim segments As Variant, segment As Variant, normalized As String, splitAt As Long
    segments = Split(target, "/")
    For Each segment In segments
        If segment = ".." Then
            splitAt = InStrRev(normalized, "/")
            If splitAt > 0 Then normalized = Left$(normalized, splitAt - 1)
        ElseIf Len(segment) > 0 And segment <> "." Then
            normalized = normalized & "/" & segment
        End If
    Next segment
    ResolveWordPartTarget = normalized
End Function

' Resolve relationship references to their content, retaining run order and rich properties.
Private Function WordSourceSignature(ByVal xml As String) As String
    Dim tree As Object, parts As Object, references As Object, emptyReferences As Object
    Set tree = LoadWordXml(CompactFlatOpc(xml))
    Set parts = CreateObject("Scripting.Dictionary")
    Set references = CreateObject("Scripting.Dictionary")
    Set emptyReferences = CreateObject("Scripting.Dictionary")
    Dim part As Object, relation As Object, name As String, target As String, payload As Object, used As Object, usedAttribute As Object
    Set used = CreateObject("Scripting.Dictionary")
    For Each usedAttribute In tree.SelectNodes("//*[local-name()='part' and @*[local-name()='name']='/word/document.xml']//@*")
        If usedAttribute.namespaceURI = "http://schemas.openxmlformats.org/officeDocument/2006/relationships" Then used(usedAttribute.Text) = True
    Next usedAttribute
    For Each part In tree.SelectNodes("//*[local-name()='part']")
        name = WordXmlAttribute(part, "name")
        If Len(name) > 0 Then Set parts(name) = part
    Next part
    If parts.Exists("/word/_rels/document.xml.rels") Then
        For Each relation In parts("/word/_rels/document.xml.rels").SelectNodes(".//*[local-name()='Relationship']")
            If used.Exists(WordXmlAttribute(relation, "Id")) Then
            target = WordXmlAttribute(relation, "Target")
            If LCase$(WordXmlAttribute(relation, "TargetMode")) <> "external" Then
                name = ResolveWordPartTarget(target)
                If Not parts.Exists(name) Then Err.Raise vbObjectError + 134, , "A source relationship is unavailable."
                Set payload = parts(name).SelectSingleNode("*[local-name()='binaryData' or local-name()='xmlData']")
                If payload Is Nothing Then
                    target = ""
                ElseIf payload.baseName = "binaryData" Then
                    target = DigestWordBinaryPayload(payload)
                Else
                    target = CanonicalWordNode(payload, emptyReferences)
                End If
            End If
            references(WordXmlAttribute(relation, "Id")) = WordXmlAttribute(relation, "Type") & "|" & target
            End If
        Next relation
    End If
    If parts.Exists("/word/document.xml") Then
        Set payload = parts("/word/document.xml").SelectSingleNode("*[local-name()='xmlData']")
    Else
        Set payload = tree.documentElement
    End If
    WordSourceSignature = CanonicalWordNode(payload, references)
End Function

Private Function WordEquationCoreSignature(ByVal xml As String) As String
    If Len(xml) = 0 Then Exit Function
    On Error GoTo Unavailable
    Dim tree As Object, parts As Object, references As Object, emptyReferences As Object
    Set tree = LoadWordXml(CompactFlatOpc(xml))
    Set parts = CreateObject("Scripting.Dictionary")
    Set references = CreateObject("Scripting.Dictionary")
    Set emptyReferences = CreateObject("Scripting.Dictionary")
    Dim part As Object, relation As Object, name As String, target As String, payload As Object, used As Object, usedAttribute As Object
    Set used = CreateObject("Scripting.Dictionary")
    For Each usedAttribute In tree.SelectNodes("//*[local-name()='part' and @*[local-name()='name']='/word/document.xml']//@*")
        If usedAttribute.namespaceURI = "http://schemas.openxmlformats.org/officeDocument/2006/relationships" Then used(usedAttribute.Text) = True
    Next usedAttribute
    For Each part In tree.SelectNodes("//*[local-name()='part']")
        name = WordXmlAttribute(part, "name")
        If Len(name) > 0 Then Set parts(name) = part
    Next part
    If parts.Exists("/word/_rels/document.xml.rels") Then
        For Each relation In parts("/word/_rels/document.xml.rels").SelectNodes(".//*[local-name()='Relationship']")
            If used.Exists(WordXmlAttribute(relation, "Id")) Then
                target = WordXmlAttribute(relation, "Target")
                If LCase$(WordXmlAttribute(relation, "TargetMode")) <> "external" Then
                    name = ResolveWordPartTarget(target)
                    If parts.Exists(name) Then
                        Set payload = parts(name).SelectSingleNode("*[local-name()='binaryData' or local-name()='xmlData']")
                        If payload Is Nothing Then
                            target = ""
                        ElseIf payload.baseName = "binaryData" Then
                            target = DigestWordBinaryPayload(payload)
                        Else
                            target = CanonicalWordNode(payload, emptyReferences)
                        End If
                    End If
                End If
                references(WordXmlAttribute(relation, "Id")) = WordXmlAttribute(relation, "Type") & "|" & target
            End If
        Next relation
    End If
    Dim eqNodes As Object, eqNode As Object, chunks() As String, chunkCount As Long, chunkCap As Long
    chunkCap = 64
    ReDim chunks(0 To chunkCap - 1)
    Set eqNodes = tree.SelectNodes("//*[local-name()='oMath' or local-name()='object']")
    For Each eqNode In eqNodes
        AppendCanonicalWordNode eqNode, references, chunks, chunkCount, chunkCap
    Next eqNode
    If chunkCount > 0 Then
        ReDim Preserve chunks(0 To chunkCount - 1)
        WordEquationCoreSignature = Join(chunks, "")
    End If
Unavailable:
End Function

Private Function DigestWordBinaryPayload(ByVal payload As Object) As String
    If payload Is Nothing Then Exit Function
    DigestWordBinaryPayload = "bin:" & HashWordBinaryText(payload.Text)
End Function

Private Function HashWordBinaryText(ByRef rawText As String) As String
    Dim rawLen As Long
    rawLen = Len(rawText)
    If rawLen = 0 Then
        HashWordBinaryText = "0:00000000:00000000"
        Exit Function
    End If

    Dim bytes() As Byte
    bytes = rawText

    Dim byteEnd As Long, byteIndex As Long, strippedLen As Long
    Dim hash1 As Long, hash2 As Long
    Dim chLow As Long, chHigh As Long, chCode As Long
    byteEnd = UBound(bytes)
    hash1 = 2166136&
    hash2 = 5381&

    For byteIndex = 0 To byteEnd Step 2
        chLow = bytes(byteIndex)
        chHigh = bytes(byteIndex + 1)
        If chHigh = 0 And chLow > 32 Then
            strippedLen = strippedLen + 1
            hash1 = (hash1 * 131& + chLow) And &H7FFFFF&
            hash2 = (hash2 * 251& + chLow) And &H7FFFFF&
        ElseIf chHigh <> 0 Or (chLow <> 9 And chLow <> 10 And chLow <> 13 And chLow <> 32) Then
            strippedLen = strippedLen + 1
            chCode = chLow + chHigh * 256&
            hash1 = (hash1 * 131& + chCode) And &H7FFFFF&
            hash2 = (hash2 * 251& + chCode) And &H7FFFFF&
        End If
    Next byteIndex

    HashWordBinaryText = CStr(strippedLen) & ":" & Right$("00000000" & Hex$(hash1), 8) & ":" & Right$("00000000" & Hex$(hash2), 8)
End Function

Private Sub AppendCanonicalChunk(ByRef chunks() As String, ByRef chunkCount As Long, ByRef chunkCap As Long, ByVal segment As String)
    If Len(segment) = 0 Then Exit Sub
    If chunkCount >= chunkCap Then
        chunkCap = chunkCap * 2
        ReDim Preserve chunks(0 To chunkCap - 1)
    End If
    chunks(chunkCount) = segment
    chunkCount = chunkCount + 1
End Sub

Private Function CanonicalWordNode(ByVal node As Object, ByVal references As Object) As String
    If node Is Nothing Then Exit Function
    Dim chunks() As String, chunkCount As Long, chunkCap As Long
    chunkCap = 64
    ReDim chunks(0 To chunkCap - 1)
    AppendCanonicalWordNode node, references, chunks, chunkCount, chunkCap
    If chunkCount = 0 Then Exit Function
    ReDim Preserve chunks(0 To chunkCount - 1)
    CanonicalWordNode = Join(chunks, "")
End Function

Private Sub AppendCanonicalWordNode(ByVal node As Object, ByVal references As Object, ByRef chunks() As String, ByRef chunkCount As Long, ByRef chunkCap As Long)
    If node Is Nothing Then Exit Sub
    Dim value As String, xmlAttribute As Object, child As Object, name As String, attributes() As String
    Dim xmlAttributeCount As Long, leftIndex As Long, rightIndex As Long, swap As String
    If node.nodeType = 3 Or node.nodeType = 4 Then
        If Not node.parentNode Is Nothing Then
            If node.parentNode.baseName = "binaryData" Then
                AppendCanonicalChunk chunks, chunkCount, chunkCap, "bin:" & HashWordBinaryText(node.nodeValue)
                Exit Sub
            End If
        End If
        value = node.nodeValue
        AppendCanonicalChunk chunks, chunkCount, chunkCap, CStr(Len(value)) & ":" & value
        Exit Sub
    End If
    If node.nodeType <> 1 Then Exit Sub
    Dim localName As String
    localName = LCase$(node.baseName)
    If localName = "prooferr" Or localName = "sectpr" Then Exit Sub
    If localName = "bookmarkstart" And WordXmlAttribute(node, "name") = "_GoBack" Then Exit Sub
    ReDim attributes(0 To node.Attributes.Length)
    For Each xmlAttribute In node.Attributes
        name = LCase$(xmlAttribute.baseName)
        If xmlAttribute.prefix <> "xmlns" And xmlAttribute.nodeName <> "xmlns" And _
            Left$(name, 4) <> "rsid" And name <> "paraid" And name <> "textid" And _
            name <> "objectid" And name <> "shapeid" And name <> "spid" And name <> "id" And _
            Not (node.namespaceURI = "urn:schemas-microsoft-com:vml" And name = "type") Then
            value = xmlAttribute.Text
            If xmlAttribute.namespaceURI = "http://schemas.openxmlformats.org/officeDocument/2006/relationships" Then
                If references.Exists(value) Then value = references(value)
            End If
            attributes(xmlAttributeCount) = xmlAttribute.namespaceURI & ":" & xmlAttribute.baseName & "=" & Len(value) & ":" & value
            xmlAttributeCount = xmlAttributeCount + 1
        ElseIf xmlAttribute.namespaceURI = "http://schemas.openxmlformats.org/officeDocument/2006/relationships" Then
            value = xmlAttribute.Text
            If references.Exists(value) Then value = references(value)
            attributes(xmlAttributeCount) = xmlAttribute.namespaceURI & ":" & xmlAttribute.baseName & "=" & Len(value) & ":" & value
            xmlAttributeCount = xmlAttributeCount + 1
        End If
    Next xmlAttribute
    If xmlAttributeCount > 0 Then
        ReDim Preserve attributes(0 To xmlAttributeCount - 1)
        For leftIndex = 0 To xmlAttributeCount - 2
            For rightIndex = leftIndex + 1 To xmlAttributeCount - 1
                If attributes(leftIndex) > attributes(rightIndex) Then
                    swap = attributes(leftIndex)
                    attributes(leftIndex) = attributes(rightIndex)
                    attributes(rightIndex) = swap
                End If
            Next rightIndex
        Next leftIndex
        value = Join(attributes, "|")
    Else
        value = ""
    End If
    AppendCanonicalChunk chunks, chunkCount, chunkCap, "<" & node.namespaceURI & ":" & node.baseName & "[" & value & "]>"
    For Each child In node.childNodes
        AppendCanonicalWordNode child, references, chunks, chunkCount, chunkCap
    Next child
    AppendCanonicalChunk chunks, chunkCount, chunkCap, "</>"
End Sub

Private Function IsEquationShape(ByVal shape As Object, ByVal shapeXml As String) As Boolean
    Dim cls As Long
    cls = QuickClassifyShape(shape)
    If cls = 1 Then
        IsEquationShape = True
        Exit Function
    ElseIf cls = -1 Then
        Exit Function
    End If
    If InStr(1, shapeXml, "Equation.", vbTextCompare) > 0 _
        Or InStr(1, shapeXml, "MathType", vbTextCompare) > 0 _
        Or InStr(1, shapeXml, "EqnTide equation", vbTextCompare) > 0 Then
        IsEquationShape = True
    End If
End Function

Private Function ResolveMatchRange(ByVal scope As Object, ByVal expected As String, ByVal guessStart As Long, ByVal minStart As Long, ByVal maxEnd As Long) As Object
    Dim matchLen As Long
    matchLen = Len(expected)
    If matchLen = 0 Or maxEnd - minStart < matchLen Then Exit Function

    Dim probe As Object
    Set probe = scope.Duplicate
    If guessStart >= minStart And guessStart + matchLen <= maxEnd Then
        probe.SetRange guessStart, guessStart + matchLen
        If probe.Text = expected Then
            Set ResolveMatchRange = probe
            Exit Function
        End If
    End If

    Dim winStart As Long, winEnd As Long
    winStart = guessStart - 256
    If winStart < minStart Then winStart = minStart
    winEnd = guessStart + matchLen + 256
    If winEnd > maxEnd Then winEnd = maxEnd
    If winEnd - winStart >= matchLen Then
        Set ResolveMatchRange = ScanRangeForMatch(probe, expected, winStart, winEnd)
        If Not ResolveMatchRange Is Nothing Then Exit Function
    End If

    Set ResolveMatchRange = ScanRangeForMatch(probe, expected, minStart, maxEnd)
End Function

Private Function ScanRangeForMatch(ByVal probe As Object, ByVal expected As String, ByVal rangeStart As Long, ByVal rangeEnd As Long) As Object
    Dim matchLen As Long
    matchLen = Len(expected)
    If rangeEnd - rangeStart < matchLen Then Exit Function

    Dim firstCh As String
    firstCh = Left$(expected, 1)
    Dim chunkSpan As Long, overlap As Long
    chunkSpan = 512
    overlap = matchLen + 8
    Dim chunkStart As Long, chunkEnd As Long, chunkText As String
    Dim pos As Long, scanEnd As Long, hitIdx As Long, guessPos As Long
    For chunkStart = rangeStart To rangeEnd - matchLen Step chunkSpan
        chunkEnd = chunkStart + chunkSpan + overlap
        If chunkEnd > rangeEnd Then chunkEnd = rangeEnd
        probe.SetRange chunkStart, chunkEnd
        chunkText = probe.Text
        hitIdx = InStr(1, chunkText, expected, vbBinaryCompare)
        If hitIdx > 0 Then
            If Len(chunkText) = (chunkEnd - chunkStart) Then
                guessPos = chunkStart + hitIdx - 1
                If guessPos + matchLen <= rangeEnd Then
                    probe.SetRange guessPos, guessPos + matchLen
                    If probe.Text = expected Then
                        Set ScanRangeForMatch = probe
                        Exit Function
                    End If
                End If
            End If
            scanEnd = chunkEnd - matchLen
            If scanEnd > chunkStart + chunkSpan + overlap - matchLen Then scanEnd = chunkStart + chunkSpan + overlap - matchLen
            For pos = chunkStart To scanEnd
                probe.SetRange pos, pos + 1
                If probe.Text = firstCh Then
                    probe.SetRange pos, pos + matchLen
                    If probe.Text = expected Then
                        Set ScanRangeForMatch = probe
                        Exit Function
                    End If
                End If
                YieldIfNeeded m_LastYield
            Next pos
        End If
        YieldIfNeeded m_LastYield
        If chunkEnd >= rangeEnd Then Exit For
    Next chunkStart
End Function

' Delimited LaTeX needs at least two "$", or "\[" or "\("; skip /analyze/latex otherwise.
Private Function HasDelimitedLatexCue(ByRef text As String) As Boolean
    Dim pos As Long
    pos = InStr(1, text, "$", vbBinaryCompare)
    If pos > 0 Then
        If InStr(pos + 1, text, "$", vbBinaryCompare) > 0 Then
            HasDelimitedLatexCue = True
            Exit Function
        End If
    End If
    If InStr(1, text, "\[", vbBinaryCompare) > 0 Then
        HasDelimitedLatexCue = True
    ElseIf InStr(1, text, "\(", vbBinaryCompare) > 0 Then
        HasDelimitedLatexCue = True
    End If
End Function

Private Function ReadBridgeToken() As String
    If Len(m_CachedBridgeToken) > 0 Then
        ReadBridgeToken = m_CachedBridgeToken
        Exit Function
    End If
    On Error GoTo TokenError
    Dim shell As Object, fso As Object, tokenPath As String, ts As Object
    Set shell = CreateObject("WScript.Shell")
    tokenPath = shell.ExpandEnvironmentStrings("%LOCALAPPDATA%") & "\eqntide\EqnTide\data\bridge.token"
    Set fso = CreateObject("Scripting.FileSystemObject")
    If fso.FileExists(tokenPath) Then
        Set ts = fso.OpenTextFile(tokenPath, 1, False)
        If Not ts.AtEndOfStream Then
            m_CachedBridgeToken = Trim(Replace(Replace(ts.ReadAll, vbCr, ""), vbLf, ""))
        End If
        ts.Close
    End If
    ReadBridgeToken = m_CachedBridgeToken
    Exit Function
TokenError:
    ReadBridgeToken = ""
End Function

Private Sub SetBridgeTokenHeader(ByVal http As Object)
    Dim token As String
    token = ReadBridgeToken()
    If Len(token) > 0 Then
        http.setRequestHeader "X-EqnTide-Token", token
    End If
End Sub

Private Function NewActionId(ByVal prefix As String) As String
    m_ActionSeq = m_ActionSeq + 1
    Randomize
    Dim tickMs As Long, randA As Long, randB As Long
    tickMs = CLng(Timer * 1000)
    randA = CLng(Rnd() * 65535)
    randB = CLng(Rnd() * 65535)
    NewActionId = prefix & "-" & Format$(Now, "yyyymmddhhnnss") & "-" & CStr(tickMs) & "-" & CStr(m_ActionSeq) & "-" & Right$("0000" & Hex$(randA), 4) & Right$("0000" & Hex$(randB), 4)
End Function

Private Function FormatSingleInvariant(ByVal num As Single) As String
    FormatSingleInvariant = Replace$(CStr(num), ",", ".")
End Function

Private Function ParseSingleInvariant(ByVal strVal As String, ByVal fallback As Single) As Single
    ParseSingleInvariant = fallback
    Dim clean As String
    clean = Trim$(strVal)
    If Len(clean) = 0 Then Exit Function
    On Error Resume Next
    ParseSingleInvariant = CSng(Val(Replace$(clean, ",", ".")))
    If Err.Number <> 0 Then ParseSingleInvariant = fallback
    On Error GoTo 0
End Function

Private Sub ReportClientError( _
    ByVal actionId As String, _
    ByVal sessionId As String, _
    ByVal operation As String, _
    ByVal stage As String, _
    ByVal message As String, _
    Optional ByVal contextPreview As String = "" _
)
    On Error Resume Next
    Dim cleanMsg As String
    cleanMsg = Left$(Trim$(message), 2000)
    If Len(cleanMsg) = 0 Then cleanMsg = "Unknown VBA error"
    Dim cleanOp As String
    cleanOp = Trim$(operation)
    If Len(cleanOp) = 0 Then cleanOp = "unknown"
    Dim cleanStage As String
    cleanStage = Trim$(stage)
    If Len(cleanStage) = 0 Then cleanStage = "unknown"

    Dim payload As String
    payload = "{"
    If Len(actionId) > 0 Then payload = payload & """action_id"":" & JsonEscape(actionId) & ","
    If Len(sessionId) > 0 Then payload = payload & """session_id"":" & JsonEscape(sessionId) & ","
    payload = payload & """source_app"":" & JsonEscape(SOURCE_APP) & _
              ",""operation"":" & JsonEscape(cleanOp) & _
              ",""stage"":" & JsonEscape(cleanStage) & _
              ",""message"":" & JsonEscape(cleanMsg)
    If Len(contextPreview) > 0 Then
        payload = payload & ",""context_preview"":" & JsonEscape(Left$(contextPreview, 500))
    End If
    payload = payload & "}"

    Dim http As Object
    Set http = CreateObject("MSXML2.ServerXMLHTTP.6.0")
    http.setTimeouts 500, 500, 1000, 1500
    http.Open "POST", BRIDGE_ROOT & "/diagnostics/client-error", False
    http.setRequestHeader "Content-Type", "application/json"
    SetBridgeTokenHeader http
    http.send payload
    On Error GoTo 0
End Sub

Private Function WaitForWordBridgeReady(ByVal maxAttempts As Long) As Boolean
    Dim attempt As Long, http As Object, ready As Boolean, deadline As Double
    For attempt = 1 To maxAttempts
        ready = False
        On Error Resume Next
        Set http = CreateObject("MSXML2.ServerXMLHTTP.6.0")
        http.setTimeouts 1000, 1000, 2000, 3000
        http.Open "GET", BRIDGE_ROOT & "/target", False
        SetBridgeTokenHeader http
        http.send
        If Err.Number = 0 Then ready = (http.Status = 200)
        If Not ready Then m_CachedBridgeToken = ""
        Err.Clear
        On Error GoTo 0
        If ready Then
            WaitForWordBridgeReady = True
            Exit Function
        End If
        deadline = Timer + 0.15
        Do While Timer < deadline
            DoEvents
            ValidateNativeActionOwner
            If Timer < deadline - 1 Then Exit Do
        Loop
    Next attempt
End Function

Private Function SendBridgePostJson( _
    ByVal endpointPath As String, _
    ByRef payload As String, _
    ByVal showHttpErrors As Boolean, _
    ByRef respText As String, _
    ByRef errKind As Long, _
    ByRef errMsg As String _
) As Boolean
    errKind = BRIDGE_ERR_NONE
    errMsg = ""
    respText = ""

    Dim targetUrl As String
    targetUrl = BRIDGE_ROOT & endpointPath
    Dim attempt As Long, launchedBridge As Boolean, hadConnectErr As Boolean
    launchedBridge = False
    For attempt = 1 To 3
        hadConnectErr = False
        On Error GoTo HttpError
        If m_SnippetHttp Is Nothing Then
            Set m_SnippetHttp = CreateObject("MSXML2.ServerXMLHTTP.6.0")
        End If
        m_SnippetHttp.setTimeouts 2000, 2000, 5000, 30000
        m_SnippetHttp.Open "POST", targetUrl, False
        m_SnippetHttp.setRequestHeader "Content-Type", "application/json"
        SetBridgeTokenHeader m_SnippetHttp
        m_SnippetHttp.send payload

        If m_SnippetHttp.Status = 200 Then
            respText = m_SnippetHttp.responseText
            SendBridgePostJson = True
            Exit Function
        ElseIf (m_SnippetHttp.Status = 401 Or m_SnippetHttp.Status = 403) And attempt < 3 Then
            m_CachedBridgeToken = ""
            Set m_SnippetHttp = Nothing
        Else
            errKind = BRIDGE_ERR_HTTP
            errMsg = "Bridge Server returned HTTP " & m_SnippetHttp.Status & ": " & m_SnippetHttp.responseText
            If showHttpErrors Then
                MsgBox errMsg, vbExclamation, "EqnTide Bridge"
            End If
            Exit Function
        End If
        GoTo RetryNext

HttpError:
        m_CachedBridgeToken = ""
        Set m_SnippetHttp = Nothing
        hadConnectErr = True
        Resume RetryNext
RetryNext:
        If hadConnectErr Then
            If Not launchedBridge Then
                launchedBridge = True
                On Error Resume Next
                CreateObject("WScript.Shell").Run "eqntide://open", 0, False
                Err.Clear
                On Error GoTo 0
                If Not WaitForWordBridgeReady(25) Then Exit For
            Else
                Exit For
            End If
        End If
    Next attempt

    errKind = BRIDGE_ERR_CONNECT
    errMsg = "Cannot connect to Bridge Server at " & targetUrl
    MsgBox errMsg & vbCrLf & _
           "Please ensure eqntide-desktop.exe (or start-server.bat) is running!", vbCritical, "EqnTide"
End Function

Private Function CallAnalyzeLatex( _
    ByRef text As String, _
    ByVal mode As String, _
    ByVal caretUtf16 As Long, _
    ByRef matches() As LatexMatchSpan, _
    ByRef matchCount As Long, _
    ByRef enclosingIndex As Long, _
    ByRef isBareLatex As Boolean, _
    ByRef errKind As Long, _
    ByRef errMsg As String _
) As Boolean
    matchCount = 0
    enclosingIndex = -1
    isBareLatex = False

    Dim payload As String
    payload = "{""text"":" & JsonEscape(text) & ",""mode"":" & JsonEscape(mode)
    If caretUtf16 >= 0 Then
        payload = payload & ",""caret_utf16"":" & CStr(caretUtf16)
    End If
    payload = payload & ",""max_match_len"":2000}"

    Dim respText As String
    If Not SendBridgePostJson("/analyze/latex", payload, False, respText, errKind, errMsg) Then
        Exit Function
    End If
    If Not ParseAnalyzeLatexResponse(respText, matches, matchCount, enclosingIndex, isBareLatex) Then
        errKind = BRIDGE_ERR_HTTP
        errMsg = "Invalid JSON response from /analyze/latex"
        Exit Function
    End If
    CallAnalyzeLatex = True
End Function

Private Function BuildBatchItemJson( _
    ByRef itemId As String, _
    ByRef dataStr As String, _
    ByRef fromFmt As String, _
    ByRef toFmt As String, _
    ByVal fontPt As Single _
) As String
    If fontPt < 1 Or fontPt > 200 Then fontPt = 12
    Dim itemHead As String, itemTail As String
    itemHead = "{""id"":" & JsonEscape(itemId) & ",""data"":"
    itemTail = ",""from"":" & JsonEscape(fromFmt) & _
               ",""to"":" & JsonEscape(toFmt) & _
               ",""font_pt"":" & FormatSingleInvariant(fontPt) & "}"
    BuildBatchItemJson = itemHead & JsonEscapeForFormat(dataStr, fromFmt) & itemTail
End Function

Private Function OrderBatchResults(ByRef sent() As String, ByVal count As Long, ByRef results() As BatchSnippetResultItem, ByVal resultCount As Long) As Boolean
    If resultCount <> count Then Exit Function
    Dim expected As Object, seen As Object, identifier As String
    Set expected = CreateObject("Scripting.Dictionary")
    Set seen = CreateObject("Scripting.Dictionary")
    Dim index As Long, found As Long, swap As BatchSnippetResultItem
    For index = 0 To count - 1
        identifier = ExtractJsonField(sent(index), "id")
        If Len(identifier) = 0 Or expected.Exists(identifier) Then Exit Function
        expected.Add identifier, True
    Next index
    For index = 0 To resultCount - 1
        identifier = results(index).ItemId
        If Not expected.Exists(identifier) Or seen.Exists(identifier) Then Exit Function
        seen.Add identifier, True
    Next index
    For index = 0 To count - 1
        identifier = ExtractJsonField(sent(index), "id")
        For found = index To count - 1
            If results(found).ItemId = identifier Then Exit For
        Next found
        If found >= count Then Exit Function
        swap = results(index)
        results(index) = results(found)
        results(found) = swap
    Next index
    OrderBatchResults = True
End Function

Private Function CallBridgeSnippets( _
    ByVal actionId As String, _
    ByVal operation As String, _
    ByRef chunkItems() As String, _
    ByVal chunkCount As Long, _
    ByRef results() As BatchSnippetResultItem, _
    ByRef resultCount As Long, _
    ByRef errKind As Long, _
    ByRef errMsg As String _
) As Boolean
    resultCount = 0
    If chunkCount <= 0 Then Exit Function

    Dim sendItems() As String
    ReDim sendItems(0 To chunkCount - 1)
    Dim idx As Long
    For idx = 0 To chunkCount - 1
        sendItems(idx) = chunkItems(idx)
        chunkItems(idx) = ""
    Next idx

    Dim payload As String
    payload = "{""action_id"":" & JsonEscape(actionId) & _
              ",""source_app"":" & JsonEscape(SOURCE_APP) & _
              ",""operation"":" & JsonEscape(operation) & _
              ",""items"":[" & Join(sendItems, ",") & "]}"

    Dim respText As String
    If Not SendBridgePostJson("/convert/snippets", payload, False, respText, errKind, errMsg) Then
        Exit Function
    End If
    If Not ParseBatchConvertResponse(respText, results, resultCount) Then
        errKind = BRIDGE_ERR_HTTP
        errMsg = "Invalid JSON response from /convert/snippets"
        Exit Function
    End If
    If Not OrderBatchResults(sendItems, chunkCount, results, resultCount) Then
        errKind = BRIDGE_ERR_HTTP
        errMsg = "Missing, duplicate or unexpected batch result IDs."
        Exit Function
    End If
    CallBridgeSnippets = True
End Function

Private Function CallConvertFlatOpcBatch( _
    ByVal actionId As String, _
    ByRef flatOpc As String, _
    ByVal targetKind As String, _
    ByVal expectedCount As Long, _
    ByRef outStatus As String, _
    ByRef items() As FlatOpcBatchItem, _
    ByRef itemCount As Long, _
    ByRef errKind As Long, _
    ByRef errMsg As String _
) As Boolean
    outStatus = ""
    itemCount = 0

    Dim payload As String
    payload = "{""flat_opc"":" & JsonEscapeXml(flatOpc) & _
              ",""target_kind"":" & JsonEscape(targetKind) & _
              ",""expected_count"":" & CStr(expectedCount) & _
              ",""action_id"":" & JsonEscape(actionId) & _
              ",""source_app"":" & JsonEscape(SOURCE_APP) & _
              ",""operation"":""toggle_tex""}"

    Dim respText As String
    If Not SendBridgePostJson("/convert/flat-opc-batch", payload, False, respText, errKind, errMsg) Then
        Exit Function
    End If
    payload = ""
    If Not ParseFlatOpcBatchResponse(respText, outStatus, items, itemCount) Then
        errKind = BRIDGE_ERR_HTTP
        errMsg = "Invalid JSON response from /convert/flat-opc-batch"
        Exit Function
    End If
    CallConvertFlatOpcBatch = True
End Function

Private Function CallBridge(ByRef dataStr As String, ByVal fromFmt As String, ByVal toFmt As String, Optional ByVal fontPt As Single = 12) As String
    Dim errKind As Long, errMsg As String
    CallBridge = CallBridgeEx(dataStr, fromFmt, toFmt, True, errKind, errMsg, fontPt)
End Function

Private Function CallBridgeEx( _
    ByRef dataStr As String, _
    ByVal fromFmt As String, _
    ByVal toFmt As String, _
    ByVal showHttpErrors As Boolean, _
    ByRef errKind As Long, _
    ByRef errMsg As String, _
    Optional ByVal fontPt As Single = 12, _
    Optional ByVal actionId As String = "", _
    Optional ByVal operation As String = "" _
) As String
    If fontPt < 1 Or fontPt > 200 Then fontPt = 12
    Dim payload As String
    payload = "{""data"":" & JsonEscapeForFormat(dataStr, fromFmt) & _
              ",""from"":" & JsonEscape(fromFmt) & _
              ",""to"":" & JsonEscape(toFmt) & _
              ",""font_pt"":" & FormatSingleInvariant(fontPt) & _
              ",""source_app"":" & JsonEscape(SOURCE_APP)
    If Len(actionId) > 0 Then payload = payload & ",""action_id"":" & JsonEscape(actionId)
    If Len(operation) > 0 Then payload = payload & ",""operation"":" & JsonEscape(operation)
    payload = payload & "}"

    Dim respText As String
    If SendBridgePostJson("/convert/snippet", payload, showHttpErrors, respText, errKind, errMsg) Then
        CallBridgeEx = ExtractJsonResult(respText)
    End If
End Function

Private Function JsonEscape(ByRef s As String) As String
    If Len(s) = 0 Then
        JsonEscape = """"""
        Exit Function
    End If
    Dim out As String
    out = s
    If InStr(1, out, "\", vbBinaryCompare) > 0 Then out = Replace$(out, "\", "\\", 1, -1, vbBinaryCompare)
    If InStr(1, out, """", vbBinaryCompare) > 0 Then out = Replace$(out, """", "\""", 1, -1, vbBinaryCompare)
    If InStr(1, out, vbCr, vbBinaryCompare) > 0 Then out = Replace$(out, vbCr, "\r", 1, -1, vbBinaryCompare)
    If InStr(1, out, vbLf, vbBinaryCompare) > 0 Then out = Replace$(out, vbLf, "\n", 1, -1, vbBinaryCompare)
    If InStr(1, out, vbTab, vbBinaryCompare) > 0 Then out = Replace$(out, vbTab, "\t", 1, -1, vbBinaryCompare)
    If InStr(1, out, ChrW$(8), vbBinaryCompare) > 0 Then out = Replace$(out, ChrW$(8), "\b", 1, -1, vbBinaryCompare)
    If InStr(1, out, ChrW$(12), vbBinaryCompare) > 0 Then out = Replace$(out, ChrW$(12), "\f", 1, -1, vbBinaryCompare)
    ' One linear scan decides whether any remaining control character needs \u escaping.
    If InStr(1, out, ChrW$(0), vbBinaryCompare) > 0 Or out Like "*[" & ChrW$(1) & "-" & ChrW$(31) & "]*" Then
        Dim c As Long
        For c = 0 To 31
            If c <> 8 And c <> 9 And c <> 10 And c <> 12 And c <> 13 Then
                If InStr(1, out, ChrW$(c), vbBinaryCompare) > 0 Then
                    out = Replace$(out, ChrW$(c), "\u" & Right$("0000" & Hex$(c), 4), 1, -1, vbBinaryCompare)
                End If
            End If
        Next c
    End If
    JsonEscape = """" & out & """"
End Function

' Fast escape for WordOpenXML-style payloads, which never contain control characters
' other than CR, LF and TAB.
Private Function JsonEscapeXml(ByRef s As String) As String
    If Len(s) = 0 Then
        JsonEscapeXml = """"""
        Exit Function
    End If
    Dim out As String
    out = s
    If InStr(1, out, "\", vbBinaryCompare) > 0 Then out = Replace$(out, "\", "\\", 1, -1, vbBinaryCompare)
    If InStr(1, out, """", vbBinaryCompare) > 0 Then out = Replace$(out, """", "\""", 1, -1, vbBinaryCompare)
    If InStr(1, out, vbCr, vbBinaryCompare) > 0 Then out = Replace$(out, vbCr, "\r", 1, -1, vbBinaryCompare)
    If InStr(1, out, vbLf, vbBinaryCompare) > 0 Then out = Replace$(out, vbLf, "\n", 1, -1, vbBinaryCompare)
    If InStr(1, out, vbTab, vbBinaryCompare) > 0 Then out = Replace$(out, vbTab, "\t", 1, -1, vbBinaryCompare)
    JsonEscapeXml = """" & out & """"
End Function

' Picks the XML fast path for flat_opc payloads and the general escaper otherwise.
Private Function JsonEscapeForFormat(ByRef dataStr As String, ByRef fmt As String) As String
    If fmt = "flat_opc" Then
        JsonEscapeForFormat = JsonEscapeXml(dataStr)
    Else
        JsonEscapeForFormat = JsonEscape(dataStr)
    End If
End Function

Private Function ExtractJsonResult(ByRef json As String) As String
    ExtractJsonResult = ExtractJsonField(json, "result")
End Function
Private Sub JsonSkipWs(ByRef json As String, ByRef pos As Long)
    Dim nLen As Long, ch As String
    nLen = Len(json)
    Do While pos <= nLen
        ch = Mid$(json, pos, 1)
        If ch <> " " And ch <> vbTab And ch <> vbCr And ch <> vbLf Then Exit Do
        pos = pos + 1
    Loop
End Sub

Private Function TryParseHex4(ByVal hexText As String, ByRef outCode As Long) As Boolean
    If Len(hexText) <> 4 Then Exit Function
    Dim idx As Long, ch As String, digit As Long, acc As Long
    acc = 0
    For idx = 1 To 4
        ch = Mid$(hexText, idx, 1)
        Select Case ch
            Case "0" To "9": digit = Asc(ch) - 48
            Case "A" To "F": digit = Asc(ch) - 55
            Case "a" To "f": digit = Asc(ch) - 87
            Case Else: Exit Function
        End Select
        acc = acc * 16 + digit
    Next idx
    outCode = acc
    TryParseHex4 = True
End Function

Private Function JsonParseString(ByRef json As String, ByRef pos As Long, ByRef outStr As String) As Boolean
    outStr = ""
    Dim nLen As Long
    nLen = Len(json)
    If pos > nLen Then Exit Function
    If Mid$(json, pos, 1) <> """" Then Exit Function

    Dim i As Long
    i = pos + 1
    Dim chunks() As String
    Dim cap As Long, cnt As Long
    cap = 16
    cnt = 0
    ReDim chunks(0 To cap - 1)

    Dim nextQuote As Long, nextSlash As Long, escChar As String, decoded As String, hexCode As Long
    Do While i <= nLen
        nextQuote = InStr(i, json, """", vbBinaryCompare)
        If nextQuote = 0 Then Exit Function
        nextSlash = InStr(i, json, "\", vbBinaryCompare)
        If nextSlash = 0 Or nextQuote < nextSlash Then
            If cnt = 0 Then
                outStr = Mid$(json, i, nextQuote - i)
            Else
                If nextQuote > i Then
                    If cnt >= cap Then
                        cap = cap * 2
                        ReDim Preserve chunks(0 To cap - 1)
                    End If
                    chunks(cnt) = Mid$(json, i, nextQuote - i)
                    cnt = cnt + 1
                End If
                ReDim Preserve chunks(0 To cnt - 1)
                outStr = Join(chunks, "")
            End If
            pos = nextQuote + 1
            JsonParseString = True
            Exit Function
        End If

        If nextSlash > i Then
            If cnt >= cap Then
                cap = cap * 2
                ReDim Preserve chunks(0 To cap - 1)
            End If
            chunks(cnt) = Mid$(json, i, nextSlash - i)
            cnt = cnt + 1
        End If

        If nextSlash + 1 > nLen Then Exit Function
        escChar = Mid$(json, nextSlash + 1, 1)
        Select Case escChar
            Case """": decoded = """": i = nextSlash + 2
            Case "\": decoded = "\": i = nextSlash + 2
            Case "/": decoded = "/": i = nextSlash + 2
            Case "n": decoded = vbLf: i = nextSlash + 2
            Case "r": decoded = vbCr: i = nextSlash + 2
            Case "t": decoded = vbTab: i = nextSlash + 2
            Case "b": decoded = ChrW$(8): i = nextSlash + 2
            Case "f": decoded = ChrW$(12): i = nextSlash + 2
            Case "u"
                If nextSlash + 5 > nLen Then Exit Function
                If Not TryParseHex4(Mid$(json, nextSlash + 2, 4), hexCode) Then Exit Function
                decoded = ChrW$(hexCode)
                i = nextSlash + 6
            Case Else
                decoded = escChar
                i = nextSlash + 2
        End Select
        If cnt >= cap Then
            cap = cap * 2
            ReDim Preserve chunks(0 To cap - 1)
        End If
        chunks(cnt) = decoded
        cnt = cnt + 1
    Loop
End Function

Private Function JsonSkipString(ByRef json As String, ByRef pos As Long) As Boolean
    Dim nLen As Long
    nLen = Len(json)
    If pos > nLen Then Exit Function
    If Mid$(json, pos, 1) <> """" Then Exit Function
    Dim i As Long, nextQuote As Long, nextSlash As Long
    i = pos + 1
    Do While i <= nLen
        nextQuote = InStr(i, json, """", vbBinaryCompare)
        If nextQuote = 0 Then Exit Function
        nextSlash = InStr(i, json, "\", vbBinaryCompare)
        If nextSlash = 0 Or nextQuote < nextSlash Then
            pos = nextQuote + 1
            JsonSkipString = True
            Exit Function
        End If
        If nextSlash + 1 > nLen Then Exit Function
        i = nextSlash + 2
    Loop
End Function

Private Function JsonSkipValue(ByRef json As String, ByRef pos As Long) As Boolean
    JsonSkipWs json, pos
    Dim nLen As Long
    nLen = Len(json)
    If pos > nLen Then Exit Function

    Dim ch As String
    ch = Mid$(json, pos, 1)
    If ch = """" Then
        JsonSkipValue = JsonSkipString(json, pos)
        Exit Function
    End If
    If ch = "{" Or ch = "[" Then
        Dim depth As Long
        depth = 1
        pos = pos + 1
        Do While pos <= nLen And depth > 0
            ch = Mid$(json, pos, 1)
            If ch = """" Then
                If Not JsonSkipString(json, pos) Then Exit Function
            ElseIf ch = "{" Or ch = "[" Then
                depth = depth + 1
                pos = pos + 1
            ElseIf ch = "}" Or ch = "]" Then
                depth = depth - 1
                pos = pos + 1
            Else
                pos = pos + 1
            End If
        Loop
        JsonSkipValue = (depth = 0)
        Exit Function
    End If

    Dim startPos As Long
    startPos = pos
    Do While pos <= nLen
        ch = Mid$(json, pos, 1)
        If ch = " " Or ch = vbTab Or ch = vbCr Or ch = vbLf Or ch = "," Or ch = "}" Or ch = "]" Then Exit Do
        pos = pos + 1
    Loop
    JsonSkipValue = (pos > startPos)
End Function

Private Function JsonReadPrimitive(ByRef json As String, ByRef pos As Long, ByRef outVal As String, ByRef outKind As Long) As Boolean
    outVal = ""
    outKind = JSON_NONE
    Dim nLen As Long, startPos As Long, ch As String
    nLen = Len(json)
    startPos = pos
    Do While pos <= nLen
        ch = Mid$(json, pos, 1)
        If ch = " " Or ch = vbTab Or ch = vbCr Or ch = vbLf Or ch = "," Or ch = "}" Or ch = "]" Then Exit Do
        pos = pos + 1
    Loop
    If pos <= startPos Then Exit Function

    Dim token As String
    token = Mid$(json, startPos, pos - startPos)
    If token = "null" Then
        outKind = JSON_NULL
        outVal = ""
    ElseIf token = "true" Or token = "false" Then
        outKind = JSON_BOOL
        outVal = token
    Else
        outKind = JSON_NUMBER
        outVal = token
    End If
    JsonReadPrimitive = True
End Function

' Reads the next "key": prefix of an object and leaves pos at the start of the value.
' Returns False at the closing brace (consumed) or on malformed input.
Private Function JsonNextKey(ByRef json As String, ByRef pos As Long, ByRef outKey As String) As Boolean
    outKey = ""
    JsonSkipWs json, pos
    Dim nLen As Long
    nLen = Len(json)
    If pos > nLen Then Exit Function

    Dim ch As String
    ch = Mid$(json, pos, 1)
    If ch = "}" Then
        pos = pos + 1
        Exit Function
    End If
    If ch = "," Then
        pos = pos + 1
        JsonSkipWs json, pos
    End If
    If pos > nLen Then Exit Function
    If Mid$(json, pos, 1) <> """" Then Exit Function
    If Not JsonParseString(json, pos, outKey) Then Exit Function

    JsonSkipWs json, pos
    If pos > nLen Then Exit Function
    If Mid$(json, pos, 1) <> ":" Then Exit Function
    pos = pos + 1
    JsonSkipWs json, pos
    If pos > nLen Then Exit Function
    JsonNextKey = True
End Function

' Reads a scalar value, or skips an object/array value without decoding it.
Private Function JsonReadValue(ByRef json As String, ByRef pos As Long, ByRef outVal As String, ByRef outKind As Long) As Boolean
    outVal = ""
    outKind = JSON_NONE
    If pos > Len(json) Then Exit Function

    Dim ch As String
    ch = Mid$(json, pos, 1)
    If ch = """" Then
        outKind = JSON_STRING
        JsonReadValue = JsonParseString(json, pos, outVal)
    ElseIf ch = "{" Then
        outKind = JSON_OBJECT
        JsonReadValue = JsonSkipValue(json, pos)
    ElseIf ch = "[" Then
        outKind = JSON_ARRAY
        JsonReadValue = JsonSkipValue(json, pos)
    Else
        JsonReadValue = JsonReadPrimitive(json, pos, outVal, outKind)
    End If
End Function

Private Function JsonNextMember( _
    ByRef json As String, _
    ByRef pos As Long, _
    ByRef outKey As String, _
    ByRef outVal As String, _
    ByRef outKind As Long, _
    ByRef outValPos As Long _
) As Boolean
    outVal = ""
    outKind = JSON_NONE
    outValPos = 0
    If Not JsonNextKey(json, pos, outKey) Then Exit Function
    outValPos = pos
    JsonNextMember = JsonReadValue(json, pos, outVal, outKind)
End Function

' Advances to the next object element of an array whose "[" was already consumed.
' Leaves pos on the element's "{". Sets arrayEnded when the closing "]" was consumed.
Private Function JsonNextObjectElement(ByRef json As String, ByRef pos As Long, ByRef arrayEnded As Boolean) As Boolean
    arrayEnded = False
    Dim nLen As Long, ch As String
    nLen = Len(json)
    Do
        JsonSkipWs json, pos
        If pos > nLen Then Exit Function
        ch = Mid$(json, pos, 1)
        If ch = "]" Then
            pos = pos + 1
            arrayEnded = True
            Exit Function
        End If
        If ch = "," Then
            pos = pos + 1
            JsonSkipWs json, pos
            If pos > nLen Then Exit Function
            ch = Mid$(json, pos, 1)
        End If
        If ch = "{" Then
            JsonNextObjectElement = True
            Exit Function
        End If
        If ch = "]" Then
            pos = pos + 1
            arrayEnded = True
            Exit Function
        End If
        If Not JsonSkipValue(json, pos) Then Exit Function
    Loop
End Function

' Single forward pass: array elements are parsed in place and never pre-skipped.
Private Function ParseAnalyzeLatexResponse( _
    ByRef json As String, _
    ByRef matches() As LatexMatchSpan, _
    ByRef matchCount As Long, _
    ByRef enclosingIndex As Long, _
    ByRef isBareLatex As Boolean _
) As Boolean
    matchCount = 0
    enclosingIndex = -1
    isBareLatex = False

    Dim pos As Long, nLen As Long
    nLen = Len(json)
    pos = 1
    JsonSkipWs json, pos
    If pos > nLen Then Exit Function
    If Mid$(json, pos, 1) <> "{" Then Exit Function
    pos = pos + 1

    Dim hasMatches As Boolean, key As String, valText As String, valKind As Long
    Dim arrayEnded As Boolean, cap As Long
    Dim mKey As String, mVal As String, mKind As Long, mValPos As Long
    Do While JsonNextKey(json, pos, key)
        If key = "matches" And pos <= nLen And Mid$(json, pos, 1) = "[" Then
            hasMatches = True
            pos = pos + 1
            cap = 16
            ReDim matches(0 To cap - 1)
            Do While JsonNextObjectElement(json, pos, arrayEnded)
                If matchCount >= cap Then
                    cap = cap * 2
                    ReDim Preserve matches(0 To cap - 1)
                End If
                pos = pos + 1
                Do While JsonNextMember(json, pos, mKey, mVal, mKind, mValPos)
                    Select Case mKey
                        Case "utf16_start": If mKind = JSON_NUMBER Then matches(matchCount).Utf16Start = CLng(mVal)
                        Case "utf16_end": If mKind = JSON_NUMBER Then matches(matchCount).Utf16End = CLng(mVal)
                        Case "raw": If mKind = JSON_STRING Then matches(matchCount).RawText = mVal
                        Case "latex": If mKind = JSON_STRING Then matches(matchCount).LatexText = mVal
                        Case "delimiter": If mKind = JSON_STRING Then matches(matchCount).Delimiter = mVal
                    End Select
                Loop
                matchCount = matchCount + 1
            Loop
            If Not arrayEnded Then Exit Function
        ElseIf JsonReadValue(json, pos, valText, valKind) Then
            If key = "enclosing_index" And valKind = JSON_NUMBER Then
                enclosingIndex = CLng(valText)
            ElseIf key = "is_bare_latex" And valKind = JSON_BOOL Then
                isBareLatex = (valText = "true")
            End If
        Else
            Exit Function
        End If
    Loop
    If hasMatches And pos > 1 And pos <= nLen + 1 Then
        If Mid$(json, pos - 1, 1) = "}" Then ParseAnalyzeLatexResponse = True
    End If
End Function

' Single forward pass: result objects are parsed in place and never pre-skipped.
Private Function ParseBatchConvertResponse( _
    ByRef json As String, _
    ByRef results() As BatchSnippetResultItem, _
    ByRef resultCount As Long _
) As Boolean
    resultCount = 0
    Dim pos As Long, nLen As Long
    nLen = Len(json)
    pos = 1
    JsonSkipWs json, pos
    If pos > nLen Then Exit Function
    If Mid$(json, pos, 1) <> "{" Then Exit Function
    pos = pos + 1

    Dim hasResults As Boolean, key As String, valText As String, valKind As Long
    Dim arrayEnded As Boolean, cap As Long
    Dim rKey As String, rVal As String, rKind As Long, rValPos As Long
    Do While JsonNextKey(json, pos, key)
        If key = "results" And pos <= nLen And Mid$(json, pos, 1) = "[" Then
            hasResults = True
            pos = pos + 1
            cap = 16
            ReDim results(0 To cap - 1)
            Do While JsonNextObjectElement(json, pos, arrayEnded)
                If resultCount >= cap Then
                    cap = cap * 2
                    ReDim Preserve results(0 To cap - 1)
                End If
                pos = pos + 1
                Do While JsonNextMember(json, pos, rKey, rVal, rKind, rValPos)
                    Select Case rKey
                        Case "id": If rKind = JSON_STRING Then results(resultCount).ItemId = rVal
                        Case "ok": If rKind = JSON_BOOL Then results(resultCount).Ok = (rVal = "true")
                        Case "status": If rKind = JSON_NUMBER Then results(resultCount).StatusCode = CLng(rVal)
                        Case "result": If rKind = JSON_STRING Then results(resultCount).ResultText = rVal
                        Case "target_mode": If rKind = JSON_STRING Then results(resultCount).TargetMode = rVal
                        Case "emf_path": If rKind = JSON_STRING Then results(resultCount).EmfPath = rVal
                        Case "png_path": If rKind = JSON_STRING Then results(resultCount).PngPath = rVal
                        Case "pptx_path": If rKind = JSON_STRING Then results(resultCount).PptxPath = rVal
                        Case "omml": If rKind = JSON_STRING Then results(resultCount).Omml = rVal
                        Case "mathml": If rKind = JSON_STRING Then results(resultCount).Mathml = rVal
                        Case "latex": If rKind = JSON_STRING Then results(resultCount).Latex = rVal
                        Case "width_pt": If rKind = JSON_NUMBER Then results(resultCount).WidthPt = ParseSingleInvariant(rVal, 0)
                        Case "height_pt": If rKind = JSON_NUMBER Then results(resultCount).HeightPt = ParseSingleInvariant(rVal, 0)
                        Case "depth_pt": If rKind = JSON_NUMBER Then results(resultCount).DepthPt = ParseSingleInvariant(rVal, 0)
                        Case "error": If rKind = JSON_STRING Then results(resultCount).ErrorText = rVal
                    End Select
                Loop
                resultCount = resultCount + 1
            Loop
            If Not arrayEnded Then Exit Function
        ElseIf Not JsonReadValue(json, pos, valText, valKind) Then
            Exit Function
        End If
    Loop
    If hasResults And pos > 1 And pos <= nLen + 1 Then
        If Mid$(json, pos - 1, 1) = "}" Then ParseBatchConvertResponse = True
    End If
End Function

' Single forward pass: flat-opc batch items are parsed in place and never pre-skipped.
Private Function ParseFlatOpcBatchResponse( _
    ByRef json As String, _
    ByRef outStatus As String, _
    ByRef items() As FlatOpcBatchItem, _
    ByRef itemCount As Long _
) As Boolean
    outStatus = ""
    itemCount = 0

    Dim pos As Long, nLen As Long
    nLen = Len(json)
    pos = 1
    JsonSkipWs json, pos
    If pos > nLen Then Exit Function
    If Mid$(json, pos, 1) <> "{" Then Exit Function
    pos = pos + 1

    Dim hasStatus As Boolean, hasItems As Boolean
    Dim key As String, valText As String, valKind As Long
    Dim arrayEnded As Boolean, cap As Long
    Dim rKey As String, rVal As String, rKind As Long, rValPos As Long
    Do While JsonNextKey(json, pos, key)
        If key = "items" And pos <= nLen And Mid$(json, pos, 1) = "[" Then
            hasItems = True
            pos = pos + 1
            cap = 16
            ReDim items(0 To cap - 1)
            Do While JsonNextObjectElement(json, pos, arrayEnded)
                If itemCount >= cap Then
                    cap = cap * 2
                    ReDim Preserve items(0 To cap - 1)
                End If
                pos = pos + 1
                Do While JsonNextMember(json, pos, rKey, rVal, rKind, rValPos)
                    Select Case rKey
                        Case "is_equation": If rKind = JSON_BOOL Then items(itemCount).IsEquation = (rVal = "true")
                        Case "ok": If rKind = JSON_BOOL Then items(itemCount).Ok = (rVal = "true")
                        Case "latex": If rKind = JSON_STRING Then items(itemCount).LatexText = rVal
                        Case "error": If rKind = JSON_STRING Then items(itemCount).ErrorText = rVal
                    End Select
                Loop
                itemCount = itemCount + 1
            Loop
            If Not arrayEnded Then Exit Function
        ElseIf JsonReadValue(json, pos, valText, valKind) Then
            If key = "status" And valKind = JSON_STRING Then
                outStatus = valText
                hasStatus = True
            End If
        Else
            Exit Function
        End If
    Loop
    If hasStatus And hasItems And pos > 1 And pos <= nLen + 1 Then
        If Mid$(json, pos - 1, 1) = "}" Then ParseFlatOpcBatchResponse = True
    End If
End Function

Private Function ExtractJsonField(ByRef json As String, ByVal field As String) As String
    Dim pos As Long
    pos = 1
    JsonSkipWs json, pos
    If pos > Len(json) Then Exit Function
    If Mid$(json, pos, 1) <> "{" Then Exit Function
    pos = pos + 1

    Dim key As String, valText As String, valKind As Long
    Do While JsonNextKey(json, pos, key)
        If Not JsonReadValue(json, pos, valText, valKind) Then Exit Function
        If key = field Then
            If valKind = JSON_STRING Or valKind = JSON_NUMBER Or valKind = JSON_BOOL Then
                ExtractJsonField = valText
            End If
            Exit Function
        End If
    Loop
End Function
