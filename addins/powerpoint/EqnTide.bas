Attribute VB_Name = "EqnTideMacros"
Option Explicit

Private Const BRIDGE_ROOT As String = "http://127.0.0.1:17890"
Private Const SOURCE_APP As String = "powerpoint"
Private Const MAX_SNIPPET_CHUNK_ITEMS As Long = 64
Private Const MAX_SNIPPET_CHUNK_BYTES As Long = 4194304
Private Const PPT_RECOVERY_REQUIRED As Long = vbObjectError + 140

' PowerPoint & Office Constants (late-bound; no PowerPoint TypeLib dependency)
Private Const ppSelectionNone As Long = 0
Private Const ppSelectionSlides As Long = 1
Private Const ppSelectionShapes As Long = 2
Private Const ppSelectionText As Long = 3

Private Const msoFalse As Long = 0
Private Const msoTrue As Long = -1
Private Const msoGroup As Long = 6
Private Const msoLinkedOLEObject As Long = 10
Private Const msoLinkedPicture As Long = 11
Private Const msoPicture As Long = 13
Private Const msoLinkedGraphic As Long = 29
Private Const msoTextOrientationHorizontal As Long = 1
Private Const ppAutoSizeShapeToFitText As Long = 1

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

Private Type PptTextSnapshot
    OwnerShape As Object
    FullRange As Object
    SourceText As String
    RawText As String
    Start As Long
    Fonts As Collection
    Paragraphs As Collection
End Type

#If VBA7 Then
Private Declare PtrSafe Sub SleepMs Lib "kernel32" Alias "Sleep" (ByVal dwMilliseconds As Long)
Private Declare PtrSafe Function SetWinTimer Lib "user32" Alias "SetTimer" ( _
    ByVal hwnd As LongPtr, _
    ByVal nIDEvent As LongPtr, _
    ByVal uElapse As Long, _
    ByVal lpTimerFunc As LongPtr _
) As LongPtr
Private Declare PtrSafe Function KillWinTimer Lib "user32" Alias "KillTimer" ( _
    ByVal hwnd As LongPtr, _
    ByVal nIDEvent As LongPtr _
) As Long
#Else
Private Declare Sub SleepMs Lib "kernel32" Alias "Sleep" (ByVal dwMilliseconds As Long)
Private Declare Function SetWinTimer Lib "user32" Alias "SetTimer" ( _
    ByVal hwnd As Long, _
    ByVal nIDEvent As Long, _
    ByVal uElapse As Long, _
    ByVal lpTimerFunc As Long _
) As Long
Private Declare Function KillWinTimer Lib "user32" Alias "KillTimer" ( _
    ByVal hwnd As Long, _
    ByVal nIDEvent As Long _
) As Long
#End If

Private m_CachedBridgeToken As String
Private m_SnippetHttp As Object
Private m_Fso As Object
Private m_ActionSeq As Long
Private m_ActionBusy As Boolean
Private m_ActionOwner As Object
Private m_ActionOwnerInvalidated As Boolean
Private m_Ribbon As IRibbonUI
Private m_AppEvents As EqnTideEvents
#If VBA7 Then
Private m_DeferredEditTimerId As LongPtr
#Else
Private m_DeferredEditTimerId As Long
#End If
Private Const NATIVE_SOURCE_CONFLICT As Long = vbObjectError + 151


Private Function BeginNativeAction() As Boolean
    If m_ActionBusy Then
        MsgBox "An equation conversion is already running. Wait for it to finish.", vbInformation, "EqnTide"
        Exit Function
    End If
    m_ActionBusy = True
    On Error GoTo Unavailable
    Set m_ActionOwner = ActivePresentation
    m_ActionOwnerInvalidated = False
    BeginNativeAction = True
    Exit Function
Unavailable:
    m_ActionBusy = False
    Set m_ActionOwner = Nothing
    MsgBox "Open a presentation before editing equations.", vbInformation, "EqnTide"
End Function

Private Sub EndNativeAction()
    Set m_ActionOwner = Nothing
    Set m_SnippetHttp = Nothing
    Set m_Fso = Nothing
    m_ActionBusy = False
End Sub

Private Function GetPptFso() As Object
    If m_Fso Is Nothing Then Set m_Fso = CreateObject("Scripting.FileSystemObject")
    Set GetPptFso = m_Fso
End Function

Private Sub ValidateNativeActionOwner()
    If Not m_ActionBusy Then Exit Sub
    On Error GoTo Changed
    If m_ActionOwnerInvalidated Then GoTo Changed
    If Not (ActivePresentation Is m_ActionOwner) Then GoTo Changed
    Exit Sub
Changed:
    m_ActionOwnerInvalidated = True
    Err.Raise NATIVE_SOURCE_CONFLICT, , "The source document or presentation changed. Start a new equation action."
End Sub

' =========================================================================
' Ribbon Callbacks, Event Hook & Add-in Entry Point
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

Public Sub Auto_Open()
    ' PowerPoint loads the global .ppam add-in and customUI14 ribbon automatically.
    EnsureAppEvents
End Sub

Public Sub Auto_Close()
    On Error Resume Next
    If m_DeferredEditTimerId <> 0 Then
        KillWinTimer 0, m_DeferredEditTimerId
        m_DeferredEditTimerId = 0
    End If
    Set m_AppEvents = Nothing
    On Error GoTo 0
End Sub

Public Sub HandleWindowBeforeDoubleClick(ByVal Sel As Object, ByRef Cancel As Boolean)
    If m_ActionBusy Then Exit Sub
    If Sel Is Nothing Then Exit Sub

    On Error GoTo Cleanup
    If Sel.Type <> ppSelectionShapes Then Exit Sub
    If Sel.ShapeRange.Count <> 1 Then Exit Sub

    Dim targetShape As Object
    Set targetShape = Sel.ShapeRange.Item(1)
    If targetShape Is Nothing Then Exit Sub

    ' Only intercept standalone embedded picture shapes; never intercept OLE, OMML, groups, or links.
    If targetShape.Type <> msoPicture Then Exit Sub

    Dim isChild As Long
    isChild = msoFalse
    On Error Resume Next
    isChild = targetShape.Child
    Err.Clear
    On Error GoTo Cleanup
    If isChild = msoTrue Then Exit Sub

    Dim picMathml As String, picLatex As String, picMode As String
    Dim picFont As Single, picDepth As Single
    If Not TryReadEqnTidePictureMetadata(targetShape, picMathml, picLatex, picFont, picDepth, picMode) Then
        Exit Sub
    End If
    If LCase$(picMode) = "omml" Then Exit Sub
    If Len(picMathml) = 0 And Len(picLatex) = 0 Then Exit Sub

    Cancel = True
    ScheduleDeferredEditEquation

Cleanup:
End Sub

Private Sub ScheduleDeferredEditEquation()
    On Error Resume Next
    If m_DeferredEditTimerId <> 0 Then
        KillWinTimer 0, m_DeferredEditTimerId
        m_DeferredEditTimerId = 0
    End If
    m_DeferredEditTimerId = SetWinTimer(0, 0, 10, AddressOf DeferredDoubleClickEditTimer)
    If m_DeferredEditTimerId = 0 Then
        On Error GoTo 0
        EditEquationMacro
    End If
    On Error GoTo 0
End Sub

#If VBA7 Then
Public Sub DeferredDoubleClickEditTimer( _
    ByVal hwnd As LongPtr, _
    ByVal uMsg As Long, _
    ByVal idEvent As LongPtr, _
    ByVal dwTime As Long _
)
#Else
Public Sub DeferredDoubleClickEditTimer( _
    ByVal hwnd As Long, _
    ByVal uMsg As Long, _
    ByVal idEvent As Long, _
    ByVal dwTime As Long _
)
#End If
    On Error Resume Next
    If m_DeferredEditTimerId <> 0 Then
        KillWinTimer 0, m_DeferredEditTimerId
        m_DeferredEditTimerId = 0
    ElseIf idEvent <> 0 Then
        KillWinTimer 0, idEvent
    End If
    Err.Clear
    On Error GoTo Cleanup
    If m_ActionBusy Then Exit Sub
    EditEquationMacro
Cleanup:
End Sub

' =========================================================================
' Core Macros: Insert, Edit, Toggle LaTeX, Batch Converter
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

Public Sub ToggleLatexMacro()
    If Not BeginNativeAction() Then Exit Sub
    Dim actionId As String
    actionId = NewActionId("ppt")

    On Error GoTo ToggleError

    Dim slide As Object
    Set slide = GetActiveSlide()
    If slide Is Nothing Then
        MsgBox "Open a presentation slide before toggling equations.", vbInformation, "EqnTide"
        GoTo ToggleActionCleanup
    End If

    Dim sel As Object
    Set sel = ActiveWindow.Selection
    Dim selType As Long
    selType = sel.Type

    Dim batchFound As Long, batchConverted As Long
    Dim bridgeAborted As Boolean, lastHttpErr As String

    If selType = ppSelectionText Then
        ToggleSelectionText slide, sel, actionId, batchFound, batchConverted, bridgeAborted, lastHttpErr
    ElseIf selType = ppSelectionShapes Then
        ToggleSelectedShapes slide, sel, actionId, batchFound, batchConverted, bridgeAborted, lastHttpErr
    Else
        MsgBox "Place the cursor inside a delimited LaTeX formula or select an equation.", vbInformation, "EqnTide"
        GoTo ToggleActionCleanup
    End If

    If Not bridgeAborted Then
        If batchFound > 1 And batchConverted < batchFound Then
            Dim summaryDetail As String
            summaryDetail = "Toggle LaTeX completed with errors." & vbCrLf & vbCrLf & _
                            "Found: " & batchFound & vbCrLf & _
                            "Converted: " & batchConverted & vbCrLf & _
                            "Errors: " & (batchFound - batchConverted)
            If Len(lastHttpErr) > 0 Then
                summaryDetail = summaryDetail & vbCrLf & vbCrLf & lastHttpErr
            End If
            MsgBox summaryDetail, vbExclamation, "EqnTide"
        ElseIf batchFound = 1 And batchConverted = 0 And Len(lastHttpErr) > 0 Then
            MsgBox lastHttpErr, vbExclamation, "EqnTide Bridge"
        End If
    End If
    GoTo ToggleActionCleanup

ToggleError:
    Dim errDesc As String, errNum As Long
    errNum = Err.Number
    errDesc = Err.Description
    On Error GoTo -1
    On Error Resume Next
    If Len(errDesc) = 0 Then errDesc = "VBA Error " & CStr(errNum)
    ReportClientError actionId, "", "toggle_tex", "toggle_latex_macro", errDesc, ""
    MsgBox "Error in Toggle LaTeX: " & errDesc & vbCrLf & _
        "Found: " & batchFound & vbCrLf & "Converted: " & batchConverted & vbCrLf & _
        "Errors: " & (batchFound - batchConverted), vbExclamation, "EqnTide"
    On Error GoTo 0
ToggleActionCleanup:
    EndNativeAction

End Sub

' =========================================================================
' Toggle LaTeX Handlers (Text Selection & Shape Selection)
' =========================================================================

Private Sub ToggleSelectionText( _
    ByVal slide As Object, _
    ByVal sel As Object, _
    ByVal actionId As String, _
    ByRef batchFound As Long, _
    ByRef batchConverted As Long, _
    ByRef bridgeAborted As Boolean, _
    ByRef lastHttpErr As String _
)
    Dim selTr As Object
    Set selTr = sel.TextRange
    Dim parentShape As Object
    Set parentShape = ResolveParentShape(selTr)
    If parentShape Is Nothing Then
        MsgBox "Place the cursor inside a textbox formula or select an equation.", vbInformation, "EqnTide"
        Exit Sub
    End If

    Dim fullTr As Object
    Set fullTr = parentShape.TextFrame.TextRange
    Dim atCaret As Boolean
    atCaret = (selTr.Length = 0)
    Dim caretPos As Long
    caretPos = selTr.Start

    Dim scopeTr As Object
    If atCaret Then
        Set scopeTr = fullTr
    Else
        Set scopeTr = selTr
    End If

    Dim handled As Boolean
    handled = ConvertDelimitedLatexInTextRange( _
        slide, parentShape, fullTr, scopeTr, atCaret, caretPos, actionId, _
        batchFound, batchConverted, bridgeAborted, lastHttpErr _
    )
    If bridgeAborted Or handled Then Exit Sub

    ' Check for inline OMML MathZones overlapping the selection or cursor
    Dim hasOverlappingMathZone As Boolean
    hasOverlappingMathZone = False
    Dim mathZones As Object
    On Error Resume Next
    Set mathZones = parentShape.TextFrame2.TextRange.MathZones
    On Error GoTo 0
    If Not mathZones Is Nothing Then
        If mathZones.Count > 0 Then
            Dim selStart As Long, selEnd As Long
            selStart = selTr.Start
            selEnd = selTr.Start + selTr.Length
            Dim idx As Long, mz As Object
            Dim mzStart As Long, mzEnd As Long
            For idx = 1 To mathZones.Count
                Set mz = parentShape.TextFrame2.TextRange.MathZones(idx, 1)
                mzStart = mz.Start
                mzEnd = mzStart + mz.Length
                If atCaret Then
                    If caretPos >= mzStart And caretPos <= mzEnd Then
                        hasOverlappingMathZone = True
                        Exit For
                    End If
                Else
                    If mzEnd > selStart And mzStart < selEnd Then
                        hasOverlappingMathZone = True
                        Exit For
                    End If
                End If
            Next idx
        End If
    End If
    If hasOverlappingMathZone Then
        MsgBox "Native OMML equations are not supported in PowerPoint.", vbInformation, "EqnTide"
        Exit Sub
    End If

    ' If non-empty selection without delimiters and without MathZones, check bare formula via bridge
    If Not atCaret Then
        Dim selText As String
        selText = selTr.Text
        If Len(Trim$(selText)) > 0 Then
            Dim bareMatches() As LatexMatchSpan
            Dim bareMatchCount As Long, bareEnclosing As Long, isBareLatex As Boolean, errKind As Long
            If Not CallAnalyzeLatex(selText, "bare_check", -1, bareMatches, bareMatchCount, bareEnclosing, isBareLatex, errKind, lastHttpErr) Then
                If errKind = BRIDGE_ERR_CONNECT Then
                    bridgeAborted = True
                ElseIf Len(lastHttpErr) > 0 Then
                    ReportClientError actionId, "", "toggle_tex", "analyze_latex_bare", lastHttpErr, Left$(selText, 200)
                    MsgBox lastHttpErr, vbExclamation, "EqnTide Bridge"
                    bridgeAborted = True
                End If
                Exit Sub
            End If
            If isBareLatex Then
                Dim rawSel As String
                rawSel = Trim$(selText)
                Do While Len(rawSel) > 0 And (Right$(rawSel, 1) = vbCr Or Right$(rawSel, 1) = vbLf)
                    rawSel = Left$(rawSel, Len(rawSel) - 1)
                Loop
                rawSel = Trim$(rawSel)
                If Len(rawSel) > 0 Then
                            ConvertSingleLatexSlice slide, parentShape, selTr, rawSel, batchFound, batchConverted, bridgeAborted, lastHttpErr, actionId
                    If Not bridgeAborted And batchConverted > 0 Then
                        DeleteShapeIfEmptyText parentShape
                    End If
                    Exit Sub
                End If
            End If
        End If
    End If

    MsgBox "Place the cursor inside a delimited LaTeX formula or select an equation.", vbInformation, "EqnTide"
End Sub

Private Sub ToggleSelectedShapes( _
    ByVal slide As Object, _
    ByVal sel As Object, _
    ByVal actionId As String, _
    ByRef batchFound As Long, _
    ByRef batchConverted As Long, _
    ByRef bridgeAborted As Boolean, _
    ByRef lastHttpErr As String _
)
    Dim shpRange As Object
    Set shpRange = sel.ShapeRange
    Dim shpCount As Long
    shpCount = shpRange.Count
    If shpCount = 0 Then
        MsgBox "Select an equation shape or delimited LaTeX textbox.", vbInformation, "EqnTide"
        Exit Sub
    End If

    Dim shapes() As Object
    ReDim shapes(1 To shpCount)
    Dim idx As Long
    For idx = 1 To shpCount
        Set shapes(idx) = shpRange.Item(idx)
    Next idx

    Dim picChunkShapes() As Object, picChunkFonts() As Single, picChunkItems() As String
    ReDim picChunkShapes(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    ReDim picChunkFonts(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    ReDim picChunkItems(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    Dim picChunkCount As Long, picChunkBytes As Long, picItemJson As String
    picChunkCount = 0
    picChunkBytes = 0

    Dim ltxChunkShapes() As Object, ltxChunkFullTrs() As Object
    Dim ltxChunkStarts() As Long, ltxChunkLens() As Long, ltxChunkFonts() As Single
    Dim ltxChunkRawTexts() As String, ltxChunkLatexes() As String, ltxChunkItems() As String
    ReDim ltxChunkShapes(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    ReDim ltxChunkFullTrs(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    ReDim ltxChunkStarts(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    ReDim ltxChunkLens(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    ReDim ltxChunkFonts(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    ReDim ltxChunkRawTexts(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    ReDim ltxChunkLatexes(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    ReDim ltxChunkItems(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    Dim ltxChunkCount As Long, ltxChunkBytes As Long
    ltxChunkCount = 0
    ltxChunkBytes = 0

    Dim shapeHasLatex() As Boolean
    ReDim shapeHasLatex(1 To shpCount)

    Dim anyHandled As Boolean
    Dim skippedOmml As Long
    skippedOmml = 0
    Dim shp As Object
    For idx = 1 To shpCount
        Set shp = shapes(idx)
        If shp.Type = msoPicture Or shp.Type = msoLinkedPicture Then
            Dim mml As String, ltx As String, fontPt As Single, depthPt As Single, eqMode As String
            If TryReadEqnTidePictureMetadata(shp, mml, ltx, fontPt, depthPt, eqMode) Then
                If LCase$(eqMode) = "omml" Then
                    skippedOmml = skippedOmml + 1
                Else
                    anyHandled = True
                    batchFound = batchFound + 1
                    If Len(ltx) > 0 Then
                        If TryReplacePptPicture(slide, shp, ltx, fontPt, lastHttpErr) Then batchConverted = batchConverted + 1
                    ElseIf Len(mml) > 0 Then
                        picItemJson = BuildBatchItemJson(CStr(batchFound), mml, "mathml", "latex", fontPt)
                        If picChunkCount > 0 And (picChunkCount >= MAX_SNIPPET_CHUNK_ITEMS Or picChunkBytes + Len(picItemJson) > MAX_SNIPPET_CHUNK_BYTES) Then
                            FlushPptPictureBatch slide, actionId, picChunkShapes, picChunkFonts, picChunkItems, picChunkCount, batchConverted, bridgeAborted, lastHttpErr
                            picChunkCount = 0
                            picChunkBytes = 0
                            If bridgeAborted Then Exit Sub
                        End If
                        Set picChunkShapes(picChunkCount) = shp
                        picChunkFonts(picChunkCount) = fontPt
                        picChunkItems(picChunkCount) = picItemJson
                        picChunkCount = picChunkCount + 1
                        picChunkBytes = picChunkBytes + Len(picItemJson)
                    Else
                        lastHttpErr = "No LaTeX source stored for an equation shape."
                    End If
                End If
            End If
        ElseIf ShapeHasTextFrame(shp) Then
            Dim fullTr As Object
            Set fullTr = shp.TextFrame.TextRange
            Dim hadTextMatch As Boolean
            hadTextMatch = QueueDelimitedLatexInTextRange( _
                slide, shp, fullTr, fullTr, False, 1, actionId, _
                batchFound, batchConverted, bridgeAborted, lastHttpErr, _
                ltxChunkShapes, ltxChunkFullTrs, ltxChunkStarts, ltxChunkLens, ltxChunkFonts, ltxChunkRawTexts, ltxChunkLatexes, ltxChunkItems, ltxChunkCount, ltxChunkBytes _
            )
            If bridgeAborted Then Exit Sub
            If hadTextMatch Then
                anyHandled = True
                shapeHasLatex(idx) = True
            Else
                Dim mathZones As Object
                Set mathZones = Nothing
                On Error Resume Next
                Set mathZones = shp.TextFrame2.TextRange.MathZones
                On Error GoTo 0
                If Not mathZones Is Nothing Then
                    If mathZones.Count > 0 Then
                        skippedOmml = skippedOmml + 1
                    End If
                End If
            End If
        ElseIf shp.Type = msoGroup Or shp.Type = msoLinkedOLEObject Or shp.Type = msoLinkedGraphic Then
            anyHandled = True
            batchFound = batchFound + 1
            lastHttpErr = "Grouped or linked targets cannot be replaced safely."
        End If
    Next idx

    If picChunkCount > 0 And Not bridgeAborted Then
        FlushPptPictureBatch slide, actionId, picChunkShapes, picChunkFonts, picChunkItems, picChunkCount, batchConverted, bridgeAborted, lastHttpErr
    Else
        ReleasePptPictureSlots picChunkShapes, picChunkItems, picChunkCount
    End If
    picChunkCount = 0
    If ltxChunkCount > 0 And Not bridgeAborted Then
        FlushPptLatexBatch slide, actionId, ltxChunkShapes, ltxChunkFullTrs, ltxChunkStarts, ltxChunkLens, ltxChunkFonts, ltxChunkRawTexts, ltxChunkLatexes, ltxChunkItems, ltxChunkCount, batchConverted, bridgeAborted, lastHttpErr
    Else
        ReleasePptLatexSlots ltxChunkShapes, ltxChunkFullTrs, ltxChunkRawTexts, ltxChunkLatexes, ltxChunkItems, ltxChunkCount
    End If
    ltxChunkCount = 0
    If batchConverted > 0 Then
        For idx = 1 To shpCount
            If shapeHasLatex(idx) Then DeleteShapeIfEmptyText shapes(idx)
        Next idx
    End If
    For idx = 1 To shpCount
        Set shapes(idx) = Nothing
    Next idx
    If bridgeAborted Then Exit Sub

    If Not anyHandled Then
        If skippedOmml > 0 Then
            MsgBox "Native OMML equations are not supported in PowerPoint.", vbInformation, "EqnTide"
        Else
            MsgBox "Place the cursor inside a delimited LaTeX formula or select an equation.", vbInformation, "EqnTide"
        End If
    End If
End Sub

Private Function ConvertDelimitedLatexInTextRange( _
    ByVal slide As Object, _
    ByVal parentShape As Object, _
    ByVal fullTr As Object, _
    ByVal scopeTr As Object, _
    ByVal atCaret As Boolean, _
    ByVal caretPos As Long, _
    ByVal actionId As String, _
    ByRef batchFound As Long, _
    ByRef batchConverted As Long, _
    ByRef bridgeAborted As Boolean, _
    ByRef lastHttpErr As String _
) As Boolean
    Dim chunkShapes() As Object, chunkFullTrs() As Object
    Dim chunkStarts() As Long, chunkLens() As Long, chunkFonts() As Single
    Dim chunkRawTexts() As String, chunkLatexes() As String, chunkItems() As String
    ReDim chunkShapes(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    ReDim chunkFullTrs(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    ReDim chunkStarts(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    ReDim chunkLens(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    ReDim chunkFonts(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    ReDim chunkRawTexts(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    ReDim chunkLatexes(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    ReDim chunkItems(0 To MAX_SNIPPET_CHUNK_ITEMS - 1)
    Dim chunkCount As Long, chunkBytes As Long
    chunkCount = 0
    chunkBytes = 0

    ConvertDelimitedLatexInTextRange = QueueDelimitedLatexInTextRange( _
        slide, parentShape, fullTr, scopeTr, atCaret, caretPos, actionId, _
        batchFound, batchConverted, bridgeAborted, lastHttpErr, _
        chunkShapes, chunkFullTrs, chunkStarts, chunkLens, chunkFonts, chunkRawTexts, chunkLatexes, chunkItems, chunkCount, chunkBytes _
    )
    If bridgeAborted Then
        ReleasePptLatexSlots chunkShapes, chunkFullTrs, chunkRawTexts, chunkLatexes, chunkItems, chunkCount
        Exit Function
    End If

    If chunkCount > 0 Then
        FlushPptLatexBatch slide, actionId, chunkShapes, chunkFullTrs, chunkStarts, chunkLens, chunkFonts, chunkRawTexts, chunkLatexes, chunkItems, chunkCount, batchConverted, bridgeAborted, lastHttpErr
        chunkCount = 0
        chunkBytes = 0
        If bridgeAborted Then Exit Function
    End If

    If batchConverted > 0 Then
        DeleteShapeIfEmptyText parentShape
    End If
End Function

Private Function QueueDelimitedLatexInTextRange( _
    ByVal slide As Object, _
    ByVal parentShape As Object, _
    ByVal fullTr As Object, _
    ByVal scopeTr As Object, _
    ByVal atCaret As Boolean, _
    ByVal caretPos As Long, _
    ByVal actionId As String, _
    ByRef batchFound As Long, _
    ByRef batchConverted As Long, _
    ByRef bridgeAborted As Boolean, _
    ByRef lastHttpErr As String, _
    ByRef chunkShapes() As Object, _
    ByRef chunkFullTrs() As Object, _
    ByRef chunkStarts() As Long, _
    ByRef chunkLens() As Long, _
    ByRef chunkFonts() As Single, _
    ByRef chunkRawTexts() As String, _
    ByRef chunkLatexes() As String, _
    ByRef chunkItems() As String, _
    ByRef chunkCount As Long, _
    ByRef chunkBytes As Long _
) As Boolean
    Dim scopeText As String
    scopeText = scopeTr.Text
    If Len(scopeText) = 0 Then Exit Function
    If Not HasDelimitedLatexCue(scopeText) Then Exit Function

    Dim analyzeMode As String, caretUtf16 As Long
    If atCaret Then
        analyzeMode = "caret"
        caretUtf16 = caretPos - scopeTr.Start
        If caretUtf16 < 0 Then caretUtf16 = 0
    Else
        analyzeMode = "delimited"
        caretUtf16 = -1
    End If

    Dim matches() As LatexMatchSpan
    Dim matchCount As Long, enclosingIndex As Long, isBareLatex As Boolean, errKind As Long
    If Not CallAnalyzeLatex(scopeText, analyzeMode, caretUtf16, matches, matchCount, enclosingIndex, isBareLatex, errKind, lastHttpErr) Then
        If errKind = BRIDGE_ERR_CONNECT Then
            bridgeAborted = True
        ElseIf Len(lastHttpErr) > 0 Then
            ReportClientError actionId, "", "toggle_tex", "analyze_latex", lastHttpErr, Left$(scopeText, 200)
            MsgBox lastHttpErr, vbExclamation, "EqnTide Bridge"
            bridgeAborted = True
        End If
        Exit Function
    End If
    If scopeTr.Text <> scopeText Then Err.Raise NATIVE_SOURCE_CONFLICT, , "Source conflict: the text changed during analysis."
    If matchCount = 0 Then Exit Function

    Dim resolveLimit As Long
    If atCaret Then
        If enclosingIndex >= 0 And enclosingIndex < matchCount Then
            resolveLimit = enclosingIndex
        Else
            Exit Function
        End If
    Else
        resolveLimit = matchCount - 1
    End If

    Dim matchStarts() As Long
    Dim matchLengths() As Long
    Dim matchFonts() As Single
    Dim matchRawTexts() As String
    Dim matchLatexes() As String
    ReDim matchStarts(0 To resolveLimit)
    ReDim matchLengths(0 To resolveLimit)
    ReDim matchFonts(0 To resolveLimit)
    ReDim matchRawTexts(0 To resolveLimit)
    ReDim matchLatexes(0 To resolveLimit)

    Dim scopeBaseStart As Long
    scopeBaseStart = scopeTr.Start

    Dim idx As Long, subTr As Object
    Dim minSearch As Long
    minSearch = scopeBaseStart
    For idx = 0 To resolveLimit
        matchLengths(idx) = -1
        Set subTr = ResolvePptMatchRange(fullTr, matches(idx).RawText, scopeBaseStart + matches(idx).Utf16Start, minSearch)
        If Not subTr Is Nothing Then
            matchStarts(idx) = subTr.Start
            matchLengths(idx) = subTr.Length
            matchFonts(idx) = ResolveTextRangeFontSize(subTr, parentShape)
            matchRawTexts(idx) = matches(idx).RawText
            matchLatexes(idx) = matches(idx).LatexText
            minSearch = subTr.Start + subTr.Length
        End If
    Next idx


    Dim startIdx As Long, endIdx As Long
    If atCaret Then
        If matchLengths(resolveLimit) <= 0 Then Exit Function
        startIdx = resolveLimit
        endIdx = resolveLimit
    Else
        startIdx = resolveLimit
        endIdx = 0
    End If

    Dim itemJson As String
    For idx = startIdx To endIdx Step -1
        If matchLengths(idx) > 0 Then
            QueueDelimitedLatexInTextRange = True
            batchFound = batchFound + 1
            itemJson = BuildBatchItemJson(CStr(batchFound), matchLatexes(idx), "latex", "picture", matchFonts(idx))
            If chunkCount > 0 And (chunkCount >= MAX_SNIPPET_CHUNK_ITEMS Or chunkBytes + Len(itemJson) > MAX_SNIPPET_CHUNK_BYTES) Then
                FlushPptLatexBatch slide, actionId, chunkShapes, chunkFullTrs, chunkStarts, chunkLens, chunkFonts, chunkRawTexts, chunkLatexes, chunkItems, chunkCount, batchConverted, bridgeAborted, lastHttpErr
                chunkCount = 0
                chunkBytes = 0
                If bridgeAborted Then Exit Function
            End If
            Set chunkShapes(chunkCount) = parentShape
            Set chunkFullTrs(chunkCount) = fullTr
            chunkStarts(chunkCount) = matchStarts(idx)
            chunkLens(chunkCount) = matchLengths(idx)
            chunkFonts(chunkCount) = matchFonts(idx)
            chunkRawTexts(chunkCount) = matchRawTexts(idx)
            chunkLatexes(chunkCount) = matchLatexes(idx)
            chunkItems(chunkCount) = itemJson
            chunkCount = chunkCount + 1
            chunkBytes = chunkBytes + Len(itemJson)
        End If
    Next idx
End Function

Private Sub ReleasePptLatexSlots( _
    ByRef chunkShapes() As Object, _
    ByRef chunkFullTrs() As Object, _
    ByRef chunkRawTexts() As String, _
    ByRef chunkLatexes() As String, _
    ByRef chunkItems() As String, _
    ByVal slotCount As Long _
)
    Dim slotIndex As Long
    For slotIndex = 0 To slotCount - 1
        Set chunkShapes(slotIndex) = Nothing
        Set chunkFullTrs(slotIndex) = Nothing
        chunkRawTexts(slotIndex) = ""
        chunkLatexes(slotIndex) = ""
        chunkItems(slotIndex) = ""
    Next slotIndex
End Sub

Private Sub ReleasePptPictureSlots(ByRef chunkShapes() As Object, ByRef chunkItems() As String, ByVal slotCount As Long)
    Dim slotIndex As Long
    For slotIndex = 0 To slotCount - 1
        Set chunkShapes(slotIndex) = Nothing
        chunkItems(slotIndex) = ""
    Next slotIndex
End Sub

Private Sub FlushPptLatexBatch( _
    ByVal slide As Object, _
    ByVal actionId As String, _
    ByRef chunkShapes() As Object, _
    ByRef chunkFullTrs() As Object, _
    ByRef chunkStarts() As Long, _
    ByRef chunkLens() As Long, _
    ByRef chunkFonts() As Single, _
    ByRef chunkRawTexts() As String, _
    ByRef chunkLatexes() As String, _
    ByRef chunkItems() As String, _
    ByVal chunkCount As Long, _
    ByRef batchConverted As Long, _
    ByRef bridgeAborted As Boolean, _
    ByRef lastHttpErr As String _
)
    If chunkCount <= 0 Then Exit Sub
    Dim sources() As Object, sourceIndex As Long, sourceText As Object
    ReDim sources(0 To chunkCount - 1)
    For sourceIndex = 0 To chunkCount - 1
        Set sources(sourceIndex) = CapturePptSource(chunkShapes(sourceIndex))
        Set sourceText = chunkShapes(sourceIndex).TextFrame.TextRange.Characters(chunkStarts(sourceIndex), chunkLens(sourceIndex))
        If sourceText.Text <> chunkRawTexts(sourceIndex) Then Err.Raise NATIVE_SOURCE_CONFLICT, , "Source conflict: a LaTeX span changed before conversion."
    Next sourceIndex
    Set sourceText = Nothing
    Dim results() As BatchSnippetResultItem
    Dim resultCount As Long, errKind As Long, errMsg As String, callOk As Boolean
    callOk = CallBridgeSnippets(actionId, "toggle_tex", chunkItems, chunkCount, results, resultCount, errKind, errMsg)
    For sourceIndex = 0 To chunkCount - 1
        chunkItems(sourceIndex) = ""
    Next sourceIndex
    If Not callOk Then
        ReleasePptLatexSlots chunkShapes, chunkFullTrs, chunkRawTexts, chunkLatexes, chunkItems, chunkCount
        Erase sources
        If errKind = BRIDGE_ERR_CONNECT Then
            bridgeAborted = True
        ElseIf Len(errMsg) > 0 Then
            lastHttpErr = errMsg
            ReportClientError actionId, "", "toggle_tex", "convert_snippets_latex", errMsg, ""
        End If
        Exit Sub
    End If

    Dim applyCount As Long, idx As Long, subTr As Object
    Dim leftPt As Single, topPt As Single, latexVal As String
    applyCount = chunkCount
    If resultCount < applyCount Then applyCount = resultCount
    On Error GoTo FlushError
    For idx = 0 To applyCount - 1
        ValidatePptSource sources(idx), slide
        DeleteTempFileQuietly results(idx).PptxPath
        If results(idx).Ok And (Len(results(idx).EmfPath) > 0 Or Len(results(idx).PngPath) > 0) Then
            Set subTr = chunkShapes(idx).TextFrame.TextRange.Characters(chunkStarts(idx), chunkLens(idx))
            ResolveTextRangeCoords subTr, chunkShapes(idx), leftPt, topPt
            latexVal = results(idx).Latex
            If Len(latexVal) = 0 Then latexVal = chunkLatexes(idx)
            If TryInsertPptBatchPicture(slide, chunkShapes(idx), subTr, leftPt, topPt, results(idx), latexVal, chunkFonts(idx), lastHttpErr) Then batchConverted = batchConverted + 1
            Set subTr = Nothing
        Else
            DeleteTempFileQuietly results(idx).EmfPath
            DeleteTempFileQuietly results(idx).PngPath
            If Len(results(idx).ErrorText) > 0 Then lastHttpErr = results(idx).ErrorText
        End If
        For sourceIndex = idx + 1 To applyCount - 1
            If sources(sourceIndex)("Id") = sources(idx)("Id") Then sources(sourceIndex)("Text") = chunkShapes(idx).TextFrame.TextRange.Text
        Next sourceIndex
        Set sources(idx) = Nothing
        Set chunkShapes(idx) = Nothing
        Set chunkFullTrs(idx) = Nothing
        chunkRawTexts(idx) = ""
        chunkLatexes(idx) = ""
    Next idx
    ReleasePptLatexSlots chunkShapes, chunkFullTrs, chunkRawTexts, chunkLatexes, chunkItems, chunkCount
    Erase sources
    Exit Sub
FlushError:
    Dim flushErrNum As Long, flushErrDesc As String
    flushErrNum = Err.Number
    flushErrDesc = Err.Description
    On Error GoTo -1
    On Error GoTo 0
    CleanupBatchResultFiles results, idx, resultCount
    ReleasePptLatexSlots chunkShapes, chunkFullTrs, chunkRawTexts, chunkLatexes, chunkItems, chunkCount
    Erase sources
    Err.Raise flushErrNum, , flushErrDesc
End Sub

Private Sub FlushPptPictureBatch( _
    ByVal slide As Object, _
    ByVal actionId As String, _
    ByRef chunkShapes() As Object, _
    ByRef chunkFonts() As Single, _
    ByRef chunkItems() As String, _
    ByVal chunkCount As Long, _
    ByRef batchConverted As Long, _
    ByRef bridgeAborted As Boolean, _
    ByRef lastHttpErr As String _
)
    If chunkCount <= 0 Then Exit Sub
    Dim sources() As Object, sourceIndex As Long
    ReDim sources(0 To chunkCount - 1)
    For sourceIndex = 0 To chunkCount - 1
        Set sources(sourceIndex) = CapturePptSource(chunkShapes(sourceIndex))
        Dim mathml As String, latex As String, fontPt As Single, depthPt As Single, mode As String
        If Not TryReadEqnTidePictureMetadata(chunkShapes(sourceIndex), mathml, latex, fontPt, depthPt, mode) Then Err.Raise NATIVE_SOURCE_CONFLICT, , "Source conflict: equation metadata is unavailable."
        If mathml <> ExtractJsonField(chunkItems(sourceIndex), "data") Then Err.Raise NATIVE_SOURCE_CONFLICT, , "Source conflict: equation metadata changed before conversion."
    Next sourceIndex
    Dim results() As BatchSnippetResultItem
    Dim resultCount As Long, errKind As Long, errMsg As String, callOk As Boolean
    callOk = CallBridgeSnippets(actionId, "toggle_tex", chunkItems, chunkCount, results, resultCount, errKind, errMsg)
    ReleasePptPictureSlots chunkShapes, chunkItems, chunkCount
    If Not callOk Then
        Erase sources
        If errKind = BRIDGE_ERR_CONNECT Then
            bridgeAborted = True
        ElseIf Len(errMsg) > 0 Then
            lastHttpErr = errMsg
            ReportClientError actionId, "", "toggle_tex", "convert_snippets_picture", errMsg, ""
        End If
        Exit Sub
    End If

    Dim applyCount As Long, idx As Long, targetShape As Object
    applyCount = chunkCount
    If resultCount < applyCount Then applyCount = resultCount
    For idx = 0 To applyCount - 1
        ValidatePptSource sources(idx), slide
        If results(idx).Ok And Len(results(idx).ResultText) > 0 Then
            Set targetShape = sources(idx)("Shape")
            If TryReplacePptPicture(slide, targetShape, results(idx).ResultText, chunkFonts(idx), lastHttpErr) Then batchConverted = batchConverted + 1
            Set targetShape = Nothing
        ElseIf Len(results(idx).ErrorText) > 0 Then
            lastHttpErr = results(idx).ErrorText
        End If
        results(idx).ResultText = ""
        Set sources(idx) = Nothing
    Next idx
    Erase sources
End Sub

Private Sub ConvertSingleLatexSlice( _
    ByVal slide As Object, _
    ByVal parentShape As Object, _
    ByVal subTr As Object, _
    ByVal rawLatex As String, _
    ByRef batchFound As Long, _
    ByRef batchConverted As Long, _
    ByRef bridgeAborted As Boolean, _
    ByRef lastHttpErr As String, _
    Optional ByVal actionId As String = "" _
)
    batchFound = batchFound + 1
    Dim sourceGuard As Object, originalText As String
    Set sourceGuard = CapturePptSource(parentShape)
    originalText = subTr.Text
    Dim fontPt As Single
    fontPt = ResolveTextRangeFontSize(subTr, parentShape)

    Dim errKind As Long, respJson As String
    respJson = CallBridgeSnippet(rawLatex, "latex", "picture", fontPt, False, errKind, lastHttpErr, actionId, "toggle_tex")
    If errKind = BRIDGE_ERR_CONNECT Then
        bridgeAborted = True
        Exit Sub
    ElseIf errKind = BRIDGE_ERR_HTTP Then
        ReportClientError actionId, "", "toggle_tex", "convert_bare", lastHttpErr, Left$(rawLatex, 200)
        Exit Sub
    End If
    If Len(respJson) = 0 Then Exit Sub

    Dim emfPath As String, pngPath As String
    Dim widthPt As Single, heightPt As Single, depthPt As Single
    Dim mathmlVal As String, latexVal As String
    emfPath = ExtractJsonField(respJson, "emf_path")
    pngPath = ExtractJsonField(respJson, "png_path")
    widthPt = ParseSingleInvariant(ExtractJsonField(respJson, "width_pt"), 0)
    heightPt = ParseSingleInvariant(ExtractJsonField(respJson, "height_pt"), 0)
    depthPt = ParseSingleInvariant(ExtractJsonField(respJson, "depth_pt"), 0)
    mathmlVal = ExtractJsonField(respJson, "mathml")
    latexVal = ExtractJsonField(respJson, "latex")
    If Len(latexVal) = 0 Then latexVal = rawLatex

    ValidatePptSource sourceGuard, slide
    If subTr.Text <> originalText Then Err.Raise NATIVE_SOURCE_CONFLICT, , "Source conflict: the original text span changed."
    Dim leftPt As Single, topPt As Single
    ResolveTextRangeCoords subTr, parentShape, leftPt, topPt
    Dim stage As Object
    Set stage = InsertPictureEquation(slide, leftPt, topPt, emfPath, pngPath, widthPt, heightPt, mathmlVal, latexVal, fontPt, depthPt, parentShape, subTr)
    If Not stage Is Nothing Then batchConverted = batchConverted + 1
End Sub

Private Sub ReplacePictureShapeWithLatexTextbox( _
    ByVal slide As Object, _
    ByVal shp As Object, _
    ByVal latexText As String, _
    ByVal fontPt As Single _
)
    RequireReplaceablePptShape slide, shp
    Dim originalCount As Long, tb As Object, mutationSource As Object
    Set mutationSource = CapturePptSource(shp)
    originalCount = slide.Shapes.Count
    On Error GoTo Failed
    Dim boxWidth As Single, boxHeight As Single
    boxWidth = shp.Width + 24
    If boxWidth < 140 Then boxWidth = 140
    boxHeight = shp.Height + 12
    If boxHeight < 36 Then boxHeight = 36
    Set tb = slide.Shapes.AddTextbox(msoTextOrientationHorizontal, shp.Left, shp.Top, boxWidth, boxHeight)
    If tb Is Nothing Then Err.Raise vbObjectError + 141, , "The replacement text box was not created."
    If slide.Shapes.Count <> originalCount + 1 Then Err.Raise vbObjectError + 141, , "Unexpected replacement shape count."
    If slide.Shapes(originalCount + 1).Id <> tb.Id Then Err.Raise vbObjectError + 141, , "The replacement shape could not be verified."
    If Abs(tb.Left - shp.Left) > 0.5 Or Abs(tb.Top - shp.Top) > 0.5 Then Err.Raise vbObjectError + 141, , "The replacement position could not be verified."
    Dim expectedText As String
    expectedText = "$" & Replace$(Replace$(latexText, vbCrLf, vbCr), vbLf, vbCr) & "$"
    tb.TextFrame.WordWrap = msoTrue
    tb.TextFrame.AutoSize = ppAutoSizeShapeToFitText
    tb.TextFrame.TextRange.Text = expectedText
    tb.TextFrame.TextRange.Font.Size = fontPt
    If tb.TextFrame.TextRange.Text <> expectedText Then Err.Raise vbObjectError + 141, , "The replacement text could not be verified."
    PreparePptLayer slide, tb, shp
    ValidatePptSource mutationSource, slide
    CommitPptSourceRemoval slide, shp, tb, originalCount
    Exit Sub
Failed:
    Dim errorNumber As Long, errorText As String, cleaned As Boolean
    errorNumber = Err.Number
    errorText = Err.Description
    If errorNumber <> PPT_RECOVERY_REQUIRED Then
        If tb Is Nothing Then
            cleaned = CleanPptPreparedShapes(slide, originalCount)
        Else
            cleaned = RemovePptStage(slide, tb)
        End If
    End If
    If Not cleaned Then Err.Raise PPT_RECOVERY_REQUIRED, , "Recovery required on slide " & slide.SlideID & ": " & errorText & SavePptSourceRecovery(mutationSource)
    Err.Raise errorNumber, , errorText
End Sub

Private Function TryReplacePptPicture(ByVal slide As Object, ByVal shape As Object, ByVal latexText As String, ByVal fontPt As Single, ByRef errorText As String) As Boolean
    On Error GoTo Failed
    ReplacePictureShapeWithLatexTextbox slide, shape, latexText, fontPt
    TryReplacePptPicture = True
    Exit Function
Failed:
    Dim errorNumber As Long
    errorNumber = Err.Number
    errorText = Err.Description
    If errorNumber = PPT_RECOVERY_REQUIRED Or errorNumber = NATIVE_SOURCE_CONFLICT Then Err.Raise errorNumber, , errorText
End Function

Private Function TryInsertPptBatchPicture(ByVal slide As Object, ByVal source As Object, ByVal textRange As Object, _
    ByVal leftPt As Single, ByVal topPt As Single, ByRef result As BatchSnippetResultItem, ByVal latexText As String, ByVal fontPt As Single, ByRef errorText As String) As Boolean
    On Error GoTo Failed
    Dim stage As Object
    Set stage = InsertPictureEquation(slide, leftPt, topPt, result.EmfPath, result.PngPath, result.WidthPt, result.HeightPt, _
        result.Mathml, latexText, fontPt, result.DepthPt, source, textRange)
    TryInsertPptBatchPicture = Not stage Is Nothing
    Exit Function
Failed:
    Dim errorNumber As Long
    errorNumber = Err.Number
    errorText = Err.Description
    If errorNumber = PPT_RECOVERY_REQUIRED Or errorNumber = NATIVE_SOURCE_CONFLICT Then Err.Raise errorNumber, , errorText
End Function

' =========================================================================
' Native Desktop Editor Session Flow (Insert & Edit)
' =========================================================================

Private Sub EditInNativeDesktop(ByVal editExisting As Boolean)
    If Not BeginNativeAction() Then Exit Sub
    Dim actionId As String, opName As String
    actionId = NewActionId("ppt")
    If editExisting Then
        opName = "edit"
    Else
        opName = "insert"
    End If

    On Error GoTo EditError

    Dim slide As Object
    Set slide = GetActiveSlide()
    If slide Is Nothing Then
        MsgBox "Open a presentation slide before editing equations.", vbInformation, "EqnTide"
        GoTo EditorActionCleanup
    End If

    Dim sel As Object
    Set sel = ActiveWindow.Selection
    Dim selType As Long
    selType = sel.Type

    Dim editKind As String
    Dim inputData As String, inputFormat As String, initialMode As String
    Dim fontPt As Single
    fontPt = 18

    Dim targetShape As Object
    Dim parentShape As Object
    Dim targetSubRange As Object
    Dim targetMz As Object
    Dim editorSource As Object
    Dim insertLeft As Single, insertTop As Single
    Dim hasSavedTextCursor As Boolean

    inputFormat = "mathml"
    editKind = "insert"

    If editExisting Then
        If selType = ppSelectionShapes Then
            If sel.ShapeRange.Count > 1 Then
                Dim multiIdx As Long, multiEqCount As Long, multiCand As Object
                Dim multiMathml As String, multiLatex As String, multiMode As String
                Dim multiFont As Single, multiDepth As Single
                multiEqCount = 0
                For multiIdx = 1 To sel.ShapeRange.Count
                    Set multiCand = sel.ShapeRange.Item(multiIdx)
                    If multiCand.Type = msoPicture Or multiCand.Type = msoLinkedPicture Then
                        If TryReadEqnTidePictureMetadata(multiCand, multiMathml, multiLatex, multiFont, multiDepth, multiMode) Then
                            multiEqCount = multiEqCount + 1
                        End If
                    End If
                Next multiIdx
                If multiEqCount > 1 Then
                    MsgBox "Multiple equations are selected. Select a single EqnTide equation to edit.", vbInformation, "EqnTide"
                Else
                    MsgBox "Multiple objects are selected. Select a single EqnTide equation to edit.", vbInformation, "EqnTide"
                End If
                GoTo EditorActionCleanup
            ElseIf sel.ShapeRange.Count = 0 Then
                MsgBox "Select a single EqnTide equation picture to edit. To convert LaTeX text, use Toggle LaTeX.", vbInformation, "EqnTide"
                GoTo EditorActionCleanup
            End If
            Set targetShape = sel.ShapeRange.Item(1)
            Set editorSource = CapturePptSource(targetShape)
            If targetShape.Type = msoPicture Or targetShape.Type = msoLinkedPicture Then
                Dim picDepth As Single, picMode As String, picLatex As String, picMathml As String
                If Not TryReadEqnTidePictureMetadata(targetShape, picMathml, picLatex, fontPt, picDepth, picMode) Then
                    MsgBox "Selected shape is not an EqnTide equation.", vbInformation, "EqnTide"
                    GoTo EditorActionCleanup
                End If
                If LCase$(picMode) = "omml" Then
                    MsgBox "Editing native OMML equations is not supported in PowerPoint.", vbInformation, "EqnTide"
                    GoTo EditorActionCleanup
                End If
                If Len(picMathml) > 0 Then
                    inputData = picMathml
                    inputFormat = "mathml"
                ElseIf Len(picLatex) > 0 Then
                    inputData = picLatex
                    inputFormat = "latex"
                Else
                    MsgBox "Selected picture does not contain EqnTide equation metadata.", vbInformation, "EqnTide"
                    GoTo EditorActionCleanup
                End If
                initialMode = "mathtype"
                editKind = "picture"
                insertLeft = targetShape.Left
                insertTop = targetShape.Top
            ElseIf ShapeHasTextFrame(targetShape) Then
                Set parentShape = targetShape
                Dim shpZones As Object
                On Error Resume Next
                Set shpZones = parentShape.TextFrame2.TextRange.MathZones
                On Error GoTo EditError
                If Not shpZones Is Nothing Then
                    If shpZones.Count > 0 Then
                        MsgBox "Editing native OMML equations is not supported in PowerPoint.", vbInformation, "EqnTide"
                        GoTo EditorActionCleanup
                    End If
                End If
                MsgBox "Select a single EqnTide equation picture to edit. To convert LaTeX text, use Toggle LaTeX.", vbInformation, "EqnTide"
                GoTo EditorActionCleanup
            ElseIf targetShape.Type = msoGroup Or targetShape.Type = msoLinkedOLEObject Or targetShape.Type = msoLinkedGraphic Then
                RequireReplaceablePptShape slide, targetShape
            Else
                MsgBox "Selected shape is not an EqnTide equation.", vbInformation, "EqnTide"
                GoTo EditorActionCleanup
            End If
        ElseIf selType = ppSelectionText Then
            Dim selTr As Object, selTr2 As Object
            On Error Resume Next
            Set selTr = sel.TextRange
            Set selTr2 = sel.TextRange2
            If selTr Is Nothing Then Set selTr = selTr2
            If Not selTr Is Nothing Then Set parentShape = ResolveParentShape(selTr)
            If parentShape Is Nothing Then Set parentShape = sel.ShapeRange.Item(1)
            On Error GoTo EditError
            If Not parentShape Is Nothing And Not selTr Is Nothing Then
                If Not selTr2 Is Nothing Then Set targetMz = FindMathZoneAtTextRange(parentShape, selTr2)
                If targetMz Is Nothing Then Set targetMz = FindMathZoneAtTextRange(parentShape, selTr)
                If Not targetMz Is Nothing Then
                    MsgBox "Editing native OMML equations is not supported in PowerPoint.", vbInformation, "EqnTide"
                    GoTo EditorActionCleanup
                End If
            End If
            MsgBox "Select a single EqnTide equation picture to edit. To convert LaTeX text, use Toggle LaTeX.", vbInformation, "EqnTide"
            GoTo EditorActionCleanup
        Else
            MsgBox "Select a single EqnTide equation picture to edit. To convert LaTeX text, use Toggle LaTeX.", vbInformation, "EqnTide"
            GoTo EditorActionCleanup
        End If
    Else
        ' Insert new equation: capture cursor/slide placement
        If selType = ppSelectionText Then
            Set targetSubRange = sel.TextRange
            Set parentShape = ResolveParentShape(targetSubRange)
            hasSavedTextCursor = Not (parentShape Is Nothing)
            If hasSavedTextCursor Then
                fontPt = ResolveTextRangeFontSize(targetSubRange, parentShape)
                ResolveTextRangeCoords targetSubRange, parentShape, insertLeft, insertTop
            Else
                ResolveSlideCenterCoords 240, 48, insertLeft, insertTop
            End If
        ElseIf selType = ppSelectionShapes Then
            If sel.ShapeRange.Count >= 1 Then
                Set targetShape = sel.ShapeRange.Item(1)
                insertLeft = targetShape.Left
                insertTop = targetShape.Top
            Else
                ResolveSlideCenterCoords 240, 48, insertLeft, insertTop
            End If
        Else
            ResolveSlideCenterCoords 240, 48, insertLeft, insertTop
        End If
    End If

    ' Validate replaceability before opening the desktop editor.
    If editKind = "picture" Then
        RequireReplaceablePptShape slide, targetShape
    End If
    If Not editorSource Is Nothing Then ValidatePptSource editorSource, slide
    CreateObject("WScript.Shell").Run "eqntide://open", 1, False

    ' Wait for an authenticated bridge without reading the shared output preference.
    Dim http As Object, response As String, sessionId As String
    Dim attempts As Long, openStatus As Long, openErrBody As String
    If Not WaitForBridgeReady(20) Then Err.Raise vbObjectError + 101, , "The local bridge did not start."

    initialMode = "mathtype"
    For attempts = 1 To 20
        openStatus = 0
        openErrBody = ""
        response = ""
        On Error Resume Next
        Set http = CreateObject("MSXML2.ServerXMLHTTP.6.0")
        http.setTimeouts 1000, 1000, 2000, 3000
        http.Open "POST", BRIDGE_ROOT & "/session/open", False
        http.setRequestHeader "Content-Type", "application/json"
        SetBridgeTokenHeader http
        http.send "{""action_id"":" & JsonEscape(actionId) & ",""source_app"":" & JsonEscape(SOURCE_APP) & ",""operation"":" & JsonEscape(opName) & ",""data"":" & JsonEscape(inputData) & ",""format"":" & JsonEscape(inputFormat) & ",""target_mode"":" & JsonEscape(initialMode) & ",""font_pt"":" & FormatSingleInvariant(fontPt) & "}"
        If Err.Number = 0 Then
            openStatus = http.Status
            If openStatus = 200 Then
                response = http.responseText
            Else
                openErrBody = http.responseText
                If openStatus = 401 Or openStatus = 403 Then m_CachedBridgeToken = ""
            End If
        Else
            m_CachedBridgeToken = ""
        End If
        Err.Clear
        On Error GoTo EditError
        If openStatus >= 400 And openStatus < 500 And openStatus <> 401 And openStatus <> 403 Then
            Err.Raise vbObjectError + 101, , "Bridge rejected the editing session (HTTP " & CStr(openStatus) & "): " & openErrBody
        End If
        sessionId = ExtractJsonField(response, "session_id")
        If Len(sessionId) > 0 Then Exit For
        DoEvents
        ValidateNativeActionOwner
        SleepMs 150
    Next attempts
    If Len(sessionId) = 0 Then Err.Raise vbObjectError + 101, , "The local bridge did not start."

    Dim timeoutCount As Long, probeHttp As Object, probeState As String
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
            ValidateNativeActionOwner
            If Not editorSource Is Nothing Then ValidatePptSource editorSource, slide
            ApplySessionReadyResult slide, response, editKind, targetShape, parentShape, targetSubRange, insertLeft, insertTop, fontPt
            response = ""
            AcknowledgeBridgeSession sessionId
            GoTo EditorActionCleanup
        End If
        If state <> "timeout" And state <> "waiting" Then
            Err.Raise vbObjectError + 102, , "The editing session returned an invalid status."
        End If
        timeoutCount = timeoutCount + 1
        If timeoutCount >= 30 Then
            timeoutCount = 0
            Set probeHttp = CreateObject("MSXML2.ServerXMLHTTP.6.0")
            probeHttp.setTimeouts 1000, 1000, 2000, 3000
            probeHttp.Open "GET", BRIDGE_ROOT & "/session/" & sessionId, False
            SetBridgeTokenHeader probeHttp
            probeHttp.send
            If probeHttp.Status <> 200 Then Err.Raise vbObjectError + 102, , "The editing session is no longer available."
            probeState = ExtractJsonField(probeHttp.responseText, "state")
            If probeState = "cancelled" Then GoTo EditorActionCleanup
            If probeState <> "waiting" And probeState <> "ready" Then Err.Raise vbObjectError + 102, , "The editing session is no longer available."
        End If
        DoEvents
        ValidateNativeActionOwner
    Loop

EditError:
    Dim message As String, errNum As Long, cancelHttp As Object
    errNum = Err.Number
    message = Err.Description
    On Error GoTo -1
    If Len(message) = 0 Then message = "VBA Error " & CStr(errNum)
    On Error Resume Next
    If Len(sessionId) > 0 Then
        Set cancelHttp = CreateObject("MSXML2.ServerXMLHTTP.6.0")
        cancelHttp.setTimeouts 500, 500, 1000, 1500
        cancelHttp.Open "POST", BRIDGE_ROOT & "/session/" & sessionId & "/cancel", False
        cancelHttp.setRequestHeader "Content-Type", "application/json"
        SetBridgeTokenHeader cancelHttp
        cancelHttp.send "{}"
    End If
    ReportClientError actionId, sessionId, opName, "native_edit", message, Left$(inputData, 200)
    If editExisting Then
        MsgBox "Failed to edit EqnTide equation: " & message, vbExclamation, "EqnTide"
    Else
        MsgBox "Failed to insert EqnTide equation: " & message, vbExclamation, "EqnTide"
    End If
    On Error GoTo 0
EditorActionCleanup:
    EndNativeAction

End Sub

Private Sub ApplySessionReadyResult( _
    ByVal slide As Object, _
    ByVal response As String, _
    ByVal editKind As String, _
    ByVal targetShape As Object, _
    ByVal parentShape As Object, _
    ByVal targetSubRange As Object, _
    ByVal insertLeft As Single, _
    ByVal insertTop As Single, _
    ByVal defaultFontPt As Single _
)
    Dim outMode As String
    outMode = LCase$(ExtractJsonField(response, "target_mode"))
    Dim emfPath As String, pngPath As String, pptxPath As String
    Dim mathmlVal As String, latexVal As String
    Dim widthPt As Single, heightPt As Single, depthPt As Single, outFontPt As Single

    emfPath = ExtractJsonField(response, "emf_path")
    pngPath = ExtractJsonField(response, "png_path")
    pptxPath = ExtractJsonField(response, "pptx_path")
    mathmlVal = ExtractJsonField(response, "mathml")
    latexVal = ExtractJsonField(response, "latex")
    widthPt = ParseSingleInvariant(ExtractJsonField(response, "width_pt"), 0)
    heightPt = ParseSingleInvariant(ExtractJsonField(response, "height_pt"), 0)
    depthPt = ParseSingleInvariant(ExtractJsonField(response, "depth_pt"), 0)
    outFontPt = ParseSingleInvariant(ExtractJsonField(response, "font_pt"), defaultFontPt)
    If outFontPt < 6 Or outFontPt > 200 Then outFontPt = defaultFontPt

    If Len(outMode) = 0 Then
        If Len(emfPath) > 0 Or Len(pngPath) > 0 Then
            outMode = "mathtype"
        Else
            outMode = "omml"
        End If
    End If

    If outMode = "mathtype" Then
        If Len(emfPath) = 0 And Len(pngPath) = 0 Then
            Err.Raise vbObjectError + 103, , "The editor did not produce a picture file."
        End If
        DeleteTempFileQuietly pptxPath

        Dim sourceShape As Object, stage As Object
        If editKind = "picture" Then
            insertLeft = targetShape.Left
            insertTop = targetShape.Top
            Set sourceShape = targetShape
        End If
        Set stage = InsertPictureEquation(slide, insertLeft, insertTop, emfPath, pngPath, widthPt, heightPt, mathmlVal, latexVal, outFontPt, depthPt, sourceShape, Nothing)
    Else
        DeleteTempFileQuietly emfPath
        DeleteTempFileQuietly pngPath
        DeleteTempFileQuietly pptxPath
        MsgBox "OMML insertion is not supported in PowerPoint.", vbInformation, "EqnTide"
    End If
End Sub

' =========================================================================
' Slide & Shape Helpers (EMF Picture, OMML Textbox, MathZones)
' =========================================================================

Private Function GetActiveSlide() As Object
    On Error Resume Next
    Dim win As Object
    Set win = Application.ActiveWindow
    If win Is Nothing Then Exit Function
    Set GetActiveSlide = win.View.Slide
    If GetActiveSlide Is Nothing Then
        If win.Selection.SlideRange.Count > 0 Then
            Set GetActiveSlide = win.Selection.SlideRange(1)
        End If
    End If
    Err.Clear
    On Error GoTo 0
End Function

Private Function ShapeHasTextFrame(ByVal shp As Object) As Boolean
    On Error GoTo Done
    ShapeHasTextFrame = (shp.HasTextFrame = msoTrue)
Done:
End Function

Private Function ResolveParentShape(ByVal tr As Object) As Object
    On Error GoTo Done
    Dim cur As Object
    Set cur = tr.Parent
    Dim depth As Long
    For depth = 1 To 4
        If cur Is Nothing Then Exit Function
        If ShapeHasTextFrame(cur) Then
            Set ResolveParentShape = cur
            Exit Function
        End If
        Set cur = cur.Parent
    Next depth
Done:
End Function

Private Function ResolveTextRangeFontSize(ByVal tr As Object, ByVal fallbackShape As Object) As Single
    Dim sz As Single
    sz = 0
    On Error Resume Next
    sz = tr.Font.Size
    If (sz < 6 Or sz > 200) And Not (fallbackShape Is Nothing) Then
        sz = fallbackShape.TextFrame.TextRange.Font.Size
    End If
    On Error GoTo 0
    If sz < 6 Or sz > 200 Then sz = 18
    ResolveTextRangeFontSize = sz
End Function

Private Sub ResolveTextRangeCoords(ByVal tr As Object, ByVal parentShape As Object, ByRef outLeft As Single, ByRef outTop As Single)
    On Error Resume Next
    outLeft = tr.BoundLeft
    outTop = tr.BoundTop
    If Err.Number <> 0 Or outLeft < -10000 Or outTop < -10000 Then
        Err.Clear
        If Not parentShape Is Nothing Then
            outLeft = parentShape.Left
            outTop = parentShape.Top
        Else
            ResolveSlideCenterCoords 120, 36, outLeft, outTop
        End If
    End If
    On Error GoTo 0
End Sub



Private Sub ResolveSlideCenterCoords(ByVal boxW As Single, ByVal boxH As Single, ByRef outLeft As Single, ByRef outTop As Single)
    Dim slideW As Single, slideH As Single
    slideW = 960
    slideH = 540
    On Error Resume Next
    slideW = ActivePresentation.PageSetup.SlideWidth
    slideH = ActivePresentation.PageSetup.SlideHeight
    On Error GoTo 0
    outLeft = (slideW - boxW) / 2
    outTop = (slideH - boxH) / 2
    If outLeft < 12 Then outLeft = 12
    If outTop < 12 Then outTop = 12
End Sub

Private Function InsertPictureEquation( _
    ByVal slide As Object, _
    ByVal leftPt As Single, _
    ByVal topPt As Single, _
    ByVal emfPath As String, _
    ByVal pngPath As String, _
    ByVal widthPt As Single, _
    ByVal heightPt As Single, _
    ByVal mathmlVal As String, _
    ByVal latexVal As String, _
    ByVal fontPt As Single, _
    ByVal depthPt As Single, _
    Optional ByVal sourceShape As Object = Nothing, _
    Optional ByVal sourceText As Object = Nothing _
) As Object
    Dim snapshot As PptTextSnapshot, hasTextSnapshot As Boolean, sourceMutationStarted As Boolean
    Dim mutationSource As Object
    Dim originalCount As Long, picShape As Object, slideIdText As String
    slideIdText = "unknown"
    On Error GoTo Failed
    slideIdText = CStr(slide.SlideID)
    originalCount = slide.Shapes.Count
    ValidateNativeActionOwner
    If Not sourceShape Is Nothing Then
        RequireReplaceablePptShape slide, sourceShape
        Set mutationSource = CapturePptSource(sourceShape)
    End If
    If Not sourceText Is Nothing Then
        CapturePptText sourceShape, sourceText, snapshot
        hasTextSnapshot = True
    End If
    Dim fso As Object
    Set fso = GetPptFso()
    Dim widthArg As Single, heightArg As Single
    widthArg = -1
    heightArg = -1
    If widthPt > 0 And heightPt > 0 Then
        widthArg = widthPt
        heightArg = heightPt
    End If
    If IsAllowedBridgePreviewFile(emfPath) Then
        If fso.FileExists(emfPath) Then Set picShape = TryAddPptPicture(slide, emfPath, leftPt, topPt, widthArg, heightArg)
    End If
    If picShape Is Nothing And IsAllowedBridgePreviewFile(pngPath) Then
        If fso.FileExists(pngPath) Then Set picShape = TryAddPptPicture(slide, pngPath, leftPt, topPt, widthArg, heightArg)
    End If
    If picShape Is Nothing Then Err.Raise vbObjectError + 105, , "Failed to prepare the equation picture."
    TagShapeMetadata picShape, "mathtype", mathmlVal, latexVal, fontPt, depthPt
    Dim alternative As String
    alternative = picShape.AlternativeText
    If Left$(alternative, 8) <> "EqnTide:" Then Err.Raise vbObjectError + 105, , "Equation metadata was not stored."
    alternative = Mid$(alternative, 9)
    If ExtractJsonField(alternative, "mathml") <> mathmlVal Or ExtractJsonField(alternative, "latex") <> latexVal Then
        Err.Raise vbObjectError + 105, , "Equation metadata could not be verified."
    End If
    PreparePptLayer slide, picShape, sourceShape
    ValidateNativeActionOwner
    If Not mutationSource Is Nothing Then ValidatePptSource mutationSource, slide
    If hasTextSnapshot Then
        If snapshot.OwnerShape.TextFrame.TextRange.Text <> snapshot.SourceText Then Err.Raise NATIVE_SOURCE_CONFLICT, , "Source conflict: the original text changed during preparation."
        sourceMutationStarted = True
        DeletePptText snapshot
    ElseIf Not sourceShape Is Nothing Then
        CommitPptSourceRemoval slide, sourceShape, picShape, originalCount
    End If
    Set InsertPictureEquation = picShape
    On Error Resume Next
    picShape.Select
    On Error GoTo 0
    ReleasePptText snapshot
    DeleteTempFileQuietly emfPath
    DeleteTempFileQuietly pngPath
    Exit Function
Failed:
    Dim errorNumber As Long, errorText As String, recovered As Boolean, stageRemoved As Boolean
    errorNumber = Err.Number
    errorText = Err.Description
    recovered = True
    If hasTextSnapshot And sourceMutationStarted Then recovered = RestorePptText(snapshot)
    If errorNumber = PPT_RECOVERY_REQUIRED And Not hasTextSnapshot Then
        ' Retain the prepared equation when source removal itself is uncertain.
        stageRemoved = False
    ElseIf Not picShape Is Nothing Then
        stageRemoved = RemovePptStage(slide, picShape)
    Else
        stageRemoved = CleanPptPreparedShapes(slide, originalCount)
    End If
    Dim recoveryInfo As String
    If Not recovered Then
        recoveryInfo = SavePptRecovery(snapshot)
    ElseIf Not stageRemoved Or errorNumber = PPT_RECOVERY_REQUIRED Then
        If Not mutationSource Is Nothing Then recoveryInfo = SavePptSourceRecovery(mutationSource)
    End If
    ReleasePptText snapshot
    DeleteTempFileQuietly emfPath
    DeleteTempFileQuietly pngPath
    If Not recovered Or Not stageRemoved Or errorNumber = PPT_RECOVERY_REQUIRED Then
        Dim locationText As String
        locationText = "slide " & slideIdText
        If hasTextSnapshot Then locationText = locationText & " near text offset " & snapshot.Start
        Err.Raise PPT_RECOVERY_REQUIRED, , "Recovery required on " & locationText & ": " & errorText & recoveryInfo
    End If
    Err.Raise errorNumber, , errorText
End Function

Private Function TryAddPptPicture(ByVal slide As Object, ByVal file As String, ByVal leftPt As Single, ByVal topPt As Single, ByVal widthPt As Single, ByVal heightPt As Single) As Object
    Dim originalCount As Long, picture As Object
    originalCount = slide.Shapes.Count
    On Error GoTo Failed
    Set picture = slide.Shapes.AddPicture(file, msoFalse, msoTrue, leftPt, topPt, widthPt, heightPt)
    If picture Is Nothing Then Err.Raise vbObjectError + 105
    If slide.Shapes.Count <> originalCount + 1 Then Err.Raise vbObjectError + 105
    If slide.Shapes(originalCount + 1).Id <> picture.Id Then Err.Raise vbObjectError + 105
    If widthPt > 0 And heightPt > 0 Then
        picture.LockAspectRatio = msoFalse
        picture.Width = widthPt
        picture.Height = heightPt
        picture.LockAspectRatio = msoTrue
    End If
    If Abs(picture.Left - leftPt) > 0.5 Or Abs(picture.Top - topPt) > 0.5 Then Err.Raise vbObjectError + 105
    If picture.Width <= 0 Or picture.Height <= 0 Then Err.Raise vbObjectError + 105
    If widthPt > 0 And heightPt > 0 Then
        If Abs(picture.Width - widthPt) > 0.5 Or Abs(picture.Height - heightPt) > 0.5 Then Err.Raise vbObjectError + 105
    End If
    Set TryAddPptPicture = picture
    Exit Function
Failed:
    If Not CleanPptPreparedShapes(slide, originalCount) Then
        Err.Raise PPT_RECOVERY_REQUIRED, , "A partially created picture could not be removed."
    End If
End Function

Private Function FindPptShapeIndex(ByVal slide As Object, ByVal shapeId As Long) As Long
    Dim idx As Long
    On Error GoTo Unavailable
    For idx = 1 To slide.Shapes.Count
        If slide.Shapes(idx).Id = shapeId Then
            FindPptShapeIndex = idx
            Exit Function
        End If
    Next idx
Unavailable:
End Function

Private Function RemovePptStage(ByVal slide As Object, ByVal stage As Object) As Boolean
    On Error GoTo Unavailable
    Dim originalCount As Long
    originalCount = slide.Shapes.Count
    If FindPptShapeIndex(slide, stage.Id) = 0 Then Exit Function
    On Error Resume Next
    stage.Delete
    Err.Clear
    On Error GoTo Unavailable
    RemovePptStage = (slide.Shapes.Count = originalCount - 1)
Unavailable:
End Function

Private Function CleanPptPreparedShapes(ByVal slide As Object, ByVal originalCount As Long) As Boolean
    On Error GoTo Unavailable
    If slide.Shapes.Count < originalCount Then Exit Function
    Do While slide.Shapes.Count > originalCount
        If Not RemovePptStage(slide, slide.Shapes(slide.Shapes.Count)) Then Exit Function
    Loop
    CleanPptPreparedShapes = True
Unavailable:
End Function

Private Function PptAngleDelta(ByVal firstAngle As Single, ByVal secondAngle As Single) As Single
    Dim diff As Single
    diff = firstAngle - secondAngle
    Do While diff > 180
        diff = diff - 360
    Loop
    Do While diff < -180
        diff = diff + 360
    Loop
    PptAngleDelta = Abs(diff)
End Function

Private Sub PreparePptLayer(ByVal slide As Object, ByVal stage As Object, ByVal source As Object)
    If source Is Nothing Then Exit Sub
    If source.HorizontalFlip <> msoTrue And source.HorizontalFlip <> msoFalse Then Err.Raise vbObjectError + 141, , "The source horizontal flip cannot be verified."
    If source.VerticalFlip <> msoTrue And source.VerticalFlip <> msoFalse Then Err.Raise vbObjectError + 141, , "The source vertical flip cannot be verified."
    stage.Rotation = 0
    If source.HorizontalFlip = msoTrue Then stage.Flip 0
    If source.VerticalFlip = msoTrue Then stage.Flip 1
    stage.Rotation = source.Rotation
    Dim sourceIndex As Long, desiredIndex As Long, remaining As Long
    sourceIndex = FindPptShapeIndex(slide, source.Id)
    If sourceIndex = 0 Then Err.Raise vbObjectError + 141, , "The source shape is unavailable."
    desiredIndex = sourceIndex + 1
    remaining = slide.Shapes.Count
    Do While FindPptShapeIndex(slide, stage.Id) > desiredIndex And remaining > 0
        stage.ZOrder 3
        remaining = remaining - 1
    Loop
    If FindPptShapeIndex(slide, stage.Id) <> desiredIndex Or PptAngleDelta(stage.Rotation, source.Rotation) > 0.02 Or _
        stage.HorizontalFlip <> source.HorizontalFlip Or stage.VerticalFlip <> source.VerticalFlip Then
        Err.Raise vbObjectError + 141, , "Replacement rotation, flips or stacking order could not be verified."
    End If
End Sub

Private Sub CommitPptSourceRemoval(ByVal slide As Object, ByVal source As Object, ByVal stage As Object, ByVal originalCount As Long)
    ValidateNativeActionOwner
    Dim position As Long, sourceId As Long, errorText As String
    sourceId = source.Id
    position = FindPptShapeIndex(slide, sourceId)
    If position = 0 Then GoTo Uncertain
    On Error Resume Next
    source.Delete
    errorText = Err.Description
    Err.Clear
    On Error GoTo Uncertain
    Dim currentCount As Long
    currentCount = slide.Shapes.Count
    If currentCount = originalCount Then
        If position >= 1 And position <= currentCount Then
            If slide.Shapes(position).Id = stage.Id Then Exit Sub
        End If
    ElseIf currentCount = originalCount + 1 Then
        If position >= 1 And position <= currentCount Then
            If slide.Shapes(position).Id = sourceId Then
                On Error GoTo 0
                Err.Raise vbObjectError + 141, , "The source shape was not removed. " & errorText
            End If
        End If
    End If
Uncertain:
    On Error GoTo -1
    On Error GoTo 0
    Err.Raise PPT_RECOVERY_REQUIRED, , "Removal of source shape " & sourceId & " could not be verified."
End Sub

Private Sub RequireNoPptActions(ByVal owner As Object)
    Dim actionIndex As Long, action As Object
    For actionIndex = 1 To 2
        Set action = owner.ActionSettings(actionIndex)
        If action.Action <> 0 Then Err.Raise vbObjectError + 142, , "Targets with hyperlinks or slide-show actions cannot be replaced safely."
        If action.SoundEffect.Type <> 0 Then Err.Raise vbObjectError + 142, , "Targets with slide-show sounds cannot be replaced safely."
    Next actionIndex
End Sub

Private Sub RequireReplaceablePptShape(ByVal slide As Object, ByVal shape As Object)
    ValidateNativeActionOwner
    If Not (slide.Parent Is m_ActionOwner) Then Err.Raise NATIVE_SOURCE_CONFLICT, , "Source conflict: the original slide is unavailable."
    Dim isChild As Long
    isChild = msoFalse
    On Error Resume Next
    isChild = shape.Child
    Err.Clear
    On Error GoTo 0
    If isChild = msoTrue Or shape.Type = msoGroup Or shape.Type = msoLinkedPicture Or _
        shape.Type = msoLinkedOLEObject Or shape.Type = msoLinkedGraphic Then
        Err.Raise vbObjectError + 142, , "Grouped or linked targets cannot be replaced safely."
    End If
    If Not (shape.Parent Is slide) Then Err.Raise vbObjectError + 142, , "The source slide changed."
    If FindPptShapeIndex(slide, shape.Id) = 0 Then Err.Raise vbObjectError + 142, , "The source shape is unavailable."
    RequireNoPptActions shape
    If ShapeHasTextFrame(shape) Then RequireNoPptActions shape.TextFrame.TextRange
    RequireNoPptAnimation slide.TimeLine.MainSequence, shape.Id
    Dim sequenceIndex As Long
    For sequenceIndex = 1 To slide.TimeLine.InteractiveSequences.Count
        RequireNoPptAnimation slide.TimeLine.InteractiveSequences(sequenceIndex), shape.Id
    Next sequenceIndex
End Sub

Private Sub RequireNoPptAnimation(ByVal sequence As Object, ByVal shapeId As Long)
    Dim effectIndex As Long, effect As Object, effectShape As Object, triggerShape As Object
    For effectIndex = 1 To sequence.Count
        Set effect = sequence(effectIndex)
        Set effectShape = Nothing
        Set triggerShape = Nothing
        On Error Resume Next
        Set effectShape = effect.Shape
        Set triggerShape = effect.Timing.TriggerShape
        Err.Clear
        On Error GoTo 0
        If Not effectShape Is Nothing Then
            If effectShape.Id = shapeId Then Err.Raise vbObjectError + 142, , "Animated targets cannot be replaced safely."
        End If
        If Not triggerShape Is Nothing Then
            If triggerShape.Id = shapeId Then Err.Raise vbObjectError + 142, , "Animated targets cannot be replaced safely."
        End If
    Next effectIndex
End Sub

Private Function PptSourceMetadata(ByVal shape As Object) As String
    Dim mathml As String, latex As String, fontPt As Single, depthPt As Single, mode As String
    Dim hasMetadata As Boolean
    hasMetadata = TryReadEqnTidePictureMetadata(shape, mathml, latex, fontPt, depthPt, mode)
    PptSourceMetadata = CStr(hasMetadata) & "|" & Len(mathml) & ":" & mathml & "|" & Len(latex) & ":" & latex & _
        "|" & mode & "|" & FormatSingleInvariant(fontPt) & "|" & FormatSingleInvariant(depthPt)
End Function

Private Function CapturePptSource(ByVal shape As Object) As Object
    ValidateNativeActionOwner
    Dim source As Object
    Set source = CreateObject("Scripting.Dictionary")
    Set source("Shape") = shape
    Set source("Slide") = shape.Parent
    source("Id") = shape.Id
    source("Type") = shape.Type
    source("AlternativeText") = shape.AlternativeText
    source("Metadata") = PptSourceMetadata(shape)
    source("Text") = ""
    If ShapeHasTextFrame(shape) Then source("Text") = shape.TextFrame.TextRange.Text
    Set CapturePptSource = source
End Function

Private Sub ValidatePptSource(ByVal source As Object, ByVal slide As Object)
    On Error GoTo Changed
    ValidateNativeActionOwner
    Dim shape As Object
    Set shape = source("Shape")
    If Not (shape.Parent Is source("Slide")) Then GoTo Changed
    If Not (slide Is source("Slide")) Then GoTo Changed
    If Not (slide.Parent Is m_ActionOwner) Then GoTo Changed
    If shape.Id <> source("Id") Or shape.Type <> source("Type") Then GoTo Changed
    If FindPptShapeIndex(slide, source("Id")) = 0 Then GoTo Changed
    If shape.AlternativeText <> source("AlternativeText") Then GoTo Changed
    If PptSourceMetadata(shape) <> source("Metadata") Then GoTo Changed
    If ShapeHasTextFrame(shape) Then
        If shape.TextFrame.TextRange.Text <> source("Text") Then GoTo Changed
    End If
    Exit Sub
Changed:
    Err.Raise NATIVE_SOURCE_CONFLICT, , "Source conflict: the original PowerPoint shape or text changed. Start a new action."
End Sub

Private Function CapturePptFormat(ByVal owner As Object, ByVal names As Variant) As Object
    Dim values As Object, name As Variant, value As Variant
    Set values = CreateObject("Scripting.Dictionary")
    For Each name In names
        value = Empty
        On Error Resume Next
        value = CallByName(owner, CStr(name), VbGet)
        If Err.Number = 0 And Not IsEmpty(value) And Not IsNull(value) Then values(CStr(name)) = value
        Err.Clear
        On Error GoTo 0
    Next name
    Set CapturePptFormat = values
End Function

Private Sub RestorePptFormat(ByVal owner As Object, ByVal values As Object)
    Dim name As Variant, current As Variant, ignored As Variant, keyName As String
    For Each name In values.Keys
        If Not IsObject(values(name)) Then
            keyName = CStr(name)
            If Left$(keyName, 4) = "Name" And VarType(values(name)) = vbString Then
                If Len(values(name)) = 0 Then GoTo NextRestoreKey
            End If
            current = CallByName(owner, keyName, VbGet)
            If current <> values(name) Then ignored = CallByName(owner, keyName, VbLet, values(name))
        End If
NextRestoreKey:
    Next name
End Sub

Private Function PptFormatMatches(ByVal owner As Object, ByVal values As Object) As Boolean
    On Error GoTo Unavailable
    Dim name As Variant, current As Variant, keyName As String
    For Each name In values.Keys
        If Not IsObject(values(name)) Then
            keyName = CStr(name)
            If Left$(keyName, 4) = "Name" And VarType(values(name)) = vbString Then
                If Len(values(name)) = 0 Then GoTo NextMatchKey
            End If
            current = CallByName(owner, keyName, VbGet)
            If VarType(values(name)) = vbSingle Or VarType(values(name)) = vbDouble Then
                If Abs(CDbl(current) - CDbl(values(name))) > 0.002 Then Exit Function
            ElseIf current <> values(name) Then
                Exit Function
            End If
        End If
NextMatchKey:
    Next name
    PptFormatMatches = True
Unavailable:
End Function

Private Function CapturePptFont(ByVal font As Object, ByVal advanced As Object) As Object
    Dim values As Object, color As Object
    Set values = CapturePptFormat(font, Array("Name", "NameAscii", "NameComplexScript", "NameFarEast", "NameOther", _
        "Size", "Bold", "Italic", "Underline", "Shadow", "Emboss", "BaselineOffset"))
    If Not values.Exists("Name") Or Not values.Exists("Size") Or Not values.Exists("Bold") Or Not values.Exists("Italic") Then
        Err.Raise vbObjectError + 143, , "The source font cannot be captured safely."
    End If
    If Len(values("Name")) = 0 Or values("Size") <= 0 Or values("Size") = 9999999 Then Err.Raise vbObjectError + 143, , "The source font is unresolved."
    If values("Bold") <> 0 And values("Bold") <> -1 Then Err.Raise vbObjectError + 143, , "The source font is mixed."
    If values("Italic") <> 0 And values("Italic") <> -1 Then Err.Raise vbObjectError + 143, , "The source font is mixed."
    Set color = CapturePptFormat(font.Color, Array("Type", "RGB", "SchemeColor", "ObjectThemeColor", "Brightness", "TintAndShade"))
    If Not color.Exists("Type") Then Err.Raise vbObjectError + 143, , "The source color cannot be captured safely."
    If color("Type") <> 1 And color("Type") <> 2 Then Err.Raise vbObjectError + 143, , "This source color is not supported for recovery."
    Set values("Color") = color
    If advanced.Fill.Type <> 1 Or advanced.Fill.Transparency <> 0 Or advanced.Line.Visible <> 0 Or _
        advanced.Glow.Radius <> 0 Or advanced.Reflection.Type <> 0 Or advanced.Shadow.Visible <> 0 Or _
        advanced.SoftEdgeFormat <> 0 Or advanced.UnderlineStyle <> 0 Then
        Err.Raise vbObjectError + 143, , "Text effects or underline styles cannot be recovered safely; use plain text for this conversion."
    End If
    Set values("Advanced") = CapturePptFormat(advanced, Array("Allcaps", "Smallcaps", "Caps", "DoubleStrikeThrough", _
        "Strike", "StrikeThrough", "Equalize", "Kerning", "Spacing", "Subscript", "Superscript"))
    Set CapturePptFont = values
End Function

Private Sub RestorePptFont(ByVal font As Object, ByVal values As Object, ByVal advanced As Object)
    RestorePptFormat font, values
    RestorePptFormat advanced, values("Advanced")
    Dim color As Object, ignored As Variant, name As Variant
    Set color = values("Color")
    If color("Type") = 1 Then
        If color.Exists("RGB") Then
            If font.Color.RGB <> color("RGB") Then font.Color.RGB = color("RGB")
        End If
    Else
        If color.Exists("ObjectThemeColor") Then
            If color("ObjectThemeColor") > 0 Then
                If font.Color.ObjectThemeColor <> color("ObjectThemeColor") Then font.Color.ObjectThemeColor = color("ObjectThemeColor")
            ElseIf color.Exists("SchemeColor") Then
                If color("SchemeColor") > 0 Then
                    If font.Color.SchemeColor <> color("SchemeColor") Then font.Color.SchemeColor = color("SchemeColor")
                End If
            End If
        ElseIf color.Exists("SchemeColor") Then
            If color("SchemeColor") > 0 Then
                If font.Color.SchemeColor <> color("SchemeColor") Then font.Color.SchemeColor = color("SchemeColor")
            End If
        End If
        For Each name In Array("Brightness", "TintAndShade")
            If color.Exists(name) Then
                If Abs(CDbl(CallByName(font.Color, CStr(name), VbGet)) - CDbl(color(name))) > 0.002 Then
                    ignored = CallByName(font.Color, CStr(name), VbLet, color(name))
                End If
            End If
        Next name
    End If
End Sub

Private Function PptColorMatches(ByVal actualColor As Object, ByVal expectedColor As Object) As Boolean
    On Error GoTo Unavailable
    If actualColor.Type <> expectedColor("Type") Then Exit Function
    If expectedColor("Type") = 1 Then
        If expectedColor.Exists("RGB") Then
            If actualColor.RGB <> expectedColor("RGB") Then Exit Function
        End If
    Else
        If expectedColor.Exists("ObjectThemeColor") And expectedColor("ObjectThemeColor") > 0 Then
            If actualColor.ObjectThemeColor <> expectedColor("ObjectThemeColor") Then Exit Function
        ElseIf expectedColor.Exists("SchemeColor") And expectedColor("SchemeColor") > 0 Then
            If actualColor.SchemeColor <> expectedColor("SchemeColor") Then Exit Function
        End If
        Dim name As Variant
        For Each name In Array("Brightness", "TintAndShade")
            If expectedColor.Exists(name) Then
                If Abs(CDbl(CallByName(actualColor, CStr(name), VbGet)) - CDbl(expectedColor(name))) > 0.002 Then Exit Function
            End If
        Next name
    End If
    PptColorMatches = True
Unavailable:
End Function

Private Function CapturePptParagraph(ByVal character As Object, ByVal offset As Long) As Object
    Dim paragraph As Object, format As Object
    Set paragraph = CreateObject("Scripting.Dictionary")
    paragraph("Offset") = offset
    Set format = character.ParagraphFormat
    Set paragraph("Format") = CapturePptFormat(format, Array("Alignment", "BaseLineAlignment", "FarEastLineBreakControl", _
        "HangingPunctuation", "LineRuleAfter", "LineRuleBefore", "LineRuleWithin", "SpaceAfter", "SpaceBefore", "SpaceWithin", "TextDirection", "WordWrap"))
    If format.Bullet.Type <> 0 Then Err.Raise vbObjectError + 143, , "Multiline bulleted text cannot be recovered safely."
    Set paragraph("Bullet") = CapturePptFormat(format.Bullet, Array("Type"))
    Set CapturePptParagraph = paragraph
End Function

Private Sub CapturePptText(ByVal shape As Object, ByVal source As Object, ByRef snapshot As PptTextSnapshot)
    If shape.TextFrame2.ThreeD.Visible <> 0 Then Err.Raise vbObjectError + 143, , "3D text cannot be recovered safely."
    Set snapshot.OwnerShape = shape
    Set snapshot.FullRange = shape.TextFrame.TextRange
    snapshot.SourceText = snapshot.FullRange.Text
    snapshot.RawText = source.Text
    Dim rawLen As Long
    rawLen = Len(snapshot.RawText)
    snapshot.Start = source.Start - snapshot.FullRange.Start + 1
    If snapshot.Start < 1 Or snapshot.Start + rawLen - 1 > Len(snapshot.SourceText) Then Err.Raise vbObjectError + 143, , "Invalid source text bounds."
    If Mid$(snapshot.SourceText, snapshot.Start, rawLen) <> snapshot.RawText Then Err.Raise vbObjectError + 143, , "The source text is unavailable."
    Set snapshot.Fonts = New Collection
    Set snapshot.Paragraphs = New Collection
    If rawLen = 0 Then Exit Sub

    Dim cuts() As Long, cutCount As Long, idx As Long, spanLen As Long
    CollectPptRunCuts shape, snapshot, rawLen, cuts, cutCount
    For idx = 0 To cutCount - 2
        spanLen = cuts(idx + 1) - cuts(idx)
        If spanLen > 0 Then CapturePptRunWithBisection shape, snapshot, cuts(idx), spanLen
    Next idx

    If InStr(snapshot.SourceText, vbCr) > 0 Or InStr(snapshot.SourceText, vbLf) > 0 Then
        Dim targetParaChar As Object
        Set targetParaChar = snapshot.FullRange.Characters(snapshot.Start, 1)
        If targetParaChar.ParagraphFormat.Bullet.Type <> 0 Or targetParaChar.ParagraphFormat.Bullet.Visible <> 0 Then
            Err.Raise vbObjectError + 143, , "Multiline bulleted text cannot be recovered safely."
        End If
    End If

    If InStr(snapshot.RawText, vbCr) > 0 Or InStr(snapshot.RawText, vbLf) > 0 Then
        Dim character As Object, beginsParagraph As Boolean
        For idx = 1 To rawLen
            beginsParagraph = (idx = 1)
            If idx > 1 Then beginsParagraph = (InStr(vbCrLf, Mid$(snapshot.RawText, idx - 1, 1)) > 0)
            If beginsParagraph Then
                Set character = snapshot.FullRange.Characters(snapshot.Start + idx - 1, 1)
                snapshot.Paragraphs.Add CapturePptParagraph(character, idx - 1)
            End If
        Next idx
        If snapshot.Start + rawLen <= Len(snapshot.SourceText) Then
            If InStr(vbCrLf, Right$(snapshot.RawText, 1)) > 0 Then
                Set character = snapshot.FullRange.Characters(snapshot.Start + rawLen, 1)
                snapshot.Paragraphs.Add CapturePptParagraph(character, rawLen)
            End If
        End If
    End If
End Sub

Private Sub AppendPptCut(ByRef cuts() As Long, ByRef cutCount As Long, ByVal pos As Long)
    If cutCount > UBound(cuts) Then ReDim Preserve cuts(0 To (UBound(cuts) + 1) * 2 - 1)
    cuts(cutCount) = pos
    cutCount = cutCount + 1
End Sub

Private Sub AddPptRunBoundaries(ByVal textRangeOwner As Object, ByVal rangeStart As Long, ByVal rawLen As Long, ByRef cuts() As Long, ByRef cutCount As Long)
    On Error Resume Next
    Dim runsObj As Object, runCount As Long, runIdx As Long, runItem As Object
    Dim relStart As Long, relEnd As Long
    Set runsObj = textRangeOwner.Runs(rangeStart, rawLen)
    If Err.Number <> 0 Or runsObj Is Nothing Then
        Err.Clear
        Exit Sub
    End If
    runCount = runsObj.Count
    If Err.Number <> 0 Or runCount <= 0 Then
        Err.Clear
        Exit Sub
    End If
    For runIdx = 1 To runCount
        Set runItem = runsObj(runIdx)
        If Err.Number = 0 And Not runItem Is Nothing Then
            relStart = runItem.Start - rangeStart
            relEnd = relStart + runItem.Length
            If relStart > 0 And relStart < rawLen Then AppendPptCut cuts, cutCount, relStart
            If relEnd > 0 And relEnd < rawLen Then AppendPptCut cuts, cutCount, relEnd
        End If
        Err.Clear
    Next runIdx
    On Error GoTo 0
End Sub

Private Sub CollectPptRunCuts(ByVal shape As Object, ByRef snapshot As PptTextSnapshot, ByVal rawLen As Long, ByRef cuts() As Long, ByRef cutCount As Long)
    ReDim cuts(0 To 15)
    AppendPptCut cuts, cutCount, 0
    AppendPptCut cuts, cutCount, rawLen
    AddPptRunBoundaries snapshot.FullRange, snapshot.Start, rawLen, cuts, cutCount
    AddPptRunBoundaries shape.TextFrame2.TextRange, snapshot.Start, rawLen, cuts, cutCount

    Dim leftIdx As Long, rightIdx As Long, swapVal As Long, uniqueCount As Long
    For leftIdx = 0 To cutCount - 2
        For rightIdx = leftIdx + 1 To cutCount - 1
            If cuts(leftIdx) > cuts(rightIdx) Then
                swapVal = cuts(leftIdx)
                cuts(leftIdx) = cuts(rightIdx)
                cuts(rightIdx) = swapVal
            End If
        Next rightIdx
    Next leftIdx
    uniqueCount = 0
    For leftIdx = 0 To cutCount - 1
        If uniqueCount = 0 Then
            cuts(uniqueCount) = cuts(leftIdx)
            uniqueCount = uniqueCount + 1
        ElseIf cuts(leftIdx) <> cuts(uniqueCount - 1) Then
            cuts(uniqueCount) = cuts(leftIdx)
            uniqueCount = uniqueCount + 1
        End If
    Next leftIdx
    cutCount = uniqueCount
End Sub

Private Function PptCapturedRunIsUniform(ByVal fontDict As Object, ByVal rangeDict As Object) As Boolean
    If fontDict Is Nothing Or rangeDict Is Nothing Then Exit Function
    If Not rangeDict.Exists("LanguageID") Or Not rangeDict.Exists("IndentLevel") Then Exit Function
    If CLng(rangeDict("LanguageID")) <= 0 Or CLng(rangeDict("IndentLevel")) < 0 Then Exit Function
    Dim propName As Variant
    For Each propName In Array("Underline", "Shadow", "Emboss")
        If fontDict.Exists(propName) Then
            If CLng(fontDict(propName)) = -2 Then Exit Function
        End If
    Next propName
    If fontDict.Exists("BaselineOffset") Then
        If CDbl(fontDict("BaselineOffset")) < -100# Or CDbl(fontDict("BaselineOffset")) > 100# Then Exit Function
    End If
    Dim colorDict As Object
    Set colorDict = fontDict("Color")
    If CLng(colorDict("Type")) = 1 Then
        If Not colorDict.Exists("RGB") Then Exit Function
        If CLng(colorDict("RGB")) < 0 Then Exit Function
    Else
        If colorDict.Exists("ObjectThemeColor") Then
            If CLng(colorDict("ObjectThemeColor")) < -1 Then Exit Function
        End If
        If colorDict.Exists("SchemeColor") Then
            If CLng(colorDict("SchemeColor")) < -1 Then Exit Function
        End If
    End If
    For Each propName In Array("Brightness", "TintAndShade")
        If colorDict.Exists(propName) Then
            If CDbl(colorDict(propName)) < -1.1 Or CDbl(colorDict(propName)) > 1.1 Then Exit Function
        End If
    Next propName
    Dim advDict As Object
    Set advDict = fontDict("Advanced")
    For Each propName In Array("Allcaps", "Smallcaps", "Caps", "DoubleStrikeThrough", "Strike", "StrikeThrough", "Subscript", "Superscript", "Equalize")
        If advDict.Exists(propName) Then
            If CLng(advDict(propName)) = -2 Then Exit Function
        End If
    Next propName
    If advDict.Exists("Kerning") Then
        If CDbl(advDict("Kerning")) < 0# Or CDbl(advDict("Kerning")) > 10000# Then Exit Function
    End If
    If advDict.Exists("Spacing") Then
        If CDbl(advDict("Spacing")) < -1000# Or CDbl(advDict("Spacing")) > 10000# Then Exit Function
    End If
    PptCapturedRunIsUniform = True
End Function

Private Sub CapturePptRunWithBisection(ByVal shape As Object, ByRef snapshot As PptTextSnapshot, ByVal runOffset As Long, ByVal runLength As Long)
    Dim runRange As Object, advRange As Object, fontDict As Object, rangeDict As Object
    Dim errNum As Long, errDesc As String
    On Error Resume Next
    Set runRange = snapshot.FullRange.Characters(snapshot.Start + runOffset, runLength)
    Set advRange = shape.TextFrame2.TextRange.Characters(snapshot.Start + runOffset, runLength)
    If Err.Number = 0 Then RequireNoPptActions runRange
    If Err.Number = 0 Then Set fontDict = CapturePptFont(runRange.Font, advRange.Font)
    If Err.Number = 0 Then Set rangeDict = CapturePptFormat(runRange, Array("LanguageID", "IndentLevel"))
    errNum = Err.Number
    errDesc = Err.Description
    Err.Clear
    On Error GoTo 0
    Set runRange = Nothing
    Set advRange = Nothing

    If errNum = 0 Then
        If runLength = 1 Or PptCapturedRunIsUniform(fontDict, rangeDict) Then
            fontDict("Offset") = runOffset
            fontDict("Length") = runLength
            Set fontDict("Range") = rangeDict
            snapshot.Fonts.Add fontDict
            Exit Sub
        End If
    ElseIf runLength = 1 Then
        Err.Raise errNum, , errDesc
    End If

    Dim halfLen As Long
    halfLen = runLength \ 2
    CapturePptRunWithBisection shape, snapshot, runOffset, halfLen
    CapturePptRunWithBisection shape, snapshot, runOffset + halfLen, runLength - halfLen
End Sub

Private Sub DeletePptText(ByRef snapshot As PptTextSnapshot)
    Set snapshot.FullRange = snapshot.OwnerShape.TextFrame.TextRange
    If snapshot.FullRange.Text <> snapshot.SourceText Then Err.Raise vbObjectError + 144, , "The source text changed before replacement."
    ' Use Text = "" instead of Delete so PowerPoint Smart Cut does not collapse adjacent spaces.
    snapshot.FullRange.Characters(snapshot.Start, Len(snapshot.RawText)).Text = ""
    Set snapshot.FullRange = snapshot.OwnerShape.TextFrame.TextRange
    Dim expected As String
    expected = Left$(snapshot.SourceText, snapshot.Start - 1) & Mid$(snapshot.SourceText, snapshot.Start + Len(snapshot.RawText))
    If snapshot.FullRange.Text <> expected Then Err.Raise vbObjectError + 144, , "The source text was not removed completely."
End Sub

Private Function RestorePptText(ByRef snapshot As PptTextSnapshot) As Boolean
    On Error GoTo Unavailable
    Set snapshot.FullRange = snapshot.OwnerShape.TextFrame.TextRange
    Dim current As String, prefix As String, suffix As String, changedLength As Long
    current = snapshot.FullRange.Text
    prefix = Left$(snapshot.SourceText, snapshot.Start - 1)
    suffix = Mid$(snapshot.SourceText, snapshot.Start + Len(snapshot.RawText))
    If current <> snapshot.SourceText Then
        If Left$(current, Len(prefix)) <> prefix Or Right$(current, Len(suffix)) <> suffix Then Exit Function
        changedLength = Len(current) - Len(prefix) - Len(suffix)
        If changedLength < 0 Then Exit Function
        If changedLength > 0 Then
            snapshot.FullRange.Characters(snapshot.Start, changedLength).Text = snapshot.RawText
        ElseIf snapshot.Start > Len(current) Then
            snapshot.FullRange.InsertAfter snapshot.RawText
        Else
            snapshot.FullRange.Characters(snapshot.Start, 1).InsertBefore snapshot.RawText
        End If
    End If
    Set snapshot.FullRange = snapshot.OwnerShape.TextFrame.TextRange
    Dim index As Long, paragraph As Object, character As Object, fontEntry As Object, runOffset As Long, runLength As Long
    For index = 1 To snapshot.Fonts.Count
        Set fontEntry = snapshot.Fonts(index)
        If fontEntry.Exists("Offset") And fontEntry.Exists("Length") Then
            runOffset = fontEntry("Offset")
            runLength = fontEntry("Length")
        Else
            runOffset = index - 1
            runLength = 1
        End If
        Set character = snapshot.FullRange.Characters(snapshot.Start + runOffset, runLength)
        RestorePptFont character.Font, fontEntry, snapshot.OwnerShape.TextFrame2.TextRange.Characters(snapshot.Start + runOffset, runLength).Font
        RestorePptFormat character, fontEntry("Range")
    Next index
    For Each paragraph In snapshot.Paragraphs
        Set character = snapshot.FullRange.Characters(snapshot.Start + paragraph("Offset"), 1)
        RestorePptFormat character.ParagraphFormat, paragraph("Format")
        RestorePptFormat character.ParagraphFormat.Bullet, paragraph("Bullet")
    Next paragraph
    If snapshot.FullRange.Text <> snapshot.SourceText Then Exit Function
    For index = 1 To snapshot.Fonts.Count
        Set fontEntry = snapshot.Fonts(index)
        If fontEntry.Exists("Offset") And fontEntry.Exists("Length") Then
            runOffset = fontEntry("Offset")
            runLength = fontEntry("Length")
        Else
            runOffset = index - 1
            runLength = 1
        End If
        Set character = snapshot.FullRange.Characters(snapshot.Start + runOffset, runLength)
        If Not PptFormatMatches(character, fontEntry("Range")) Then Exit Function
        If Not PptFormatMatches(character.Font, fontEntry) Then Exit Function
        If Not PptColorMatches(character.Font.Color, fontEntry("Color")) Then Exit Function
        If Not PptFormatMatches(snapshot.OwnerShape.TextFrame2.TextRange.Characters(snapshot.Start + runOffset, runLength).Font, fontEntry("Advanced")) Then Exit Function
    Next index
    For Each paragraph In snapshot.Paragraphs
        Set character = snapshot.FullRange.Characters(snapshot.Start + paragraph("Offset"), 1)
        If Not PptFormatMatches(character.ParagraphFormat, paragraph("Format")) Then Exit Function
        If Not PptFormatMatches(character.ParagraphFormat.Bullet, paragraph("Bullet")) Then Exit Function
    Next paragraph
    RestorePptText = True
Unavailable:
End Function

Private Sub ReleasePptText(ByRef snapshot As PptTextSnapshot)
    Set snapshot.OwnerShape = Nothing
    Set snapshot.FullRange = Nothing
    Set snapshot.Fonts = Nothing
    Set snapshot.Paragraphs = Nothing
    snapshot.SourceText = ""
    snapshot.RawText = ""
End Sub

Private Function RecoveryValueJson(ByVal value As Variant) As String
    Dim result As String, key As Variant, index As Long
    If IsObject(value) Then
        If TypeName(value) = "Collection" Then
            result = "["
            For index = 1 To value.Count
                If index > 1 Then result = result & ","
                result = result & RecoveryValueJson(value(index))
            Next index
            RecoveryValueJson = result & "]"
        Else
            result = "{"
            For Each key In value.Keys
                If Len(result) > 1 Then result = result & ","
                result = result & JsonEscape(CStr(key)) & ":" & RecoveryValueJson(value(key))
            Next key
            RecoveryValueJson = result & "}"
        End If
    ElseIf VarType(value) = vbString Then
        RecoveryValueJson = JsonEscape(CStr(value))
    ElseIf VarType(value) = vbBoolean Then
        If value Then RecoveryValueJson = "true" Else RecoveryValueJson = "false"
    ElseIf IsNumeric(value) Then
        RecoveryValueJson = NormalizeJsonNumberText(Replace$(CStr(value), ",", "."))
    Else
        RecoveryValueJson = "null"
    End If
End Function

Private Function SavePptSourceRecovery(ByVal source As Object) As String
    On Error GoTo Unavailable
    Dim payload As String
    payload = "{""shape_id"":" & CStr(source("Id")) & ",""source_text"":" & JsonEscape(CStr(source("Text"))) & _
        ",""alternative_text"":" & JsonEscape(CStr(source("AlternativeText"))) & ",""metadata"":" & JsonEscape(CStr(source("Metadata"))) & "}"
    SavePptSourceRecovery = SaveRecoveryPayload(payload, ".json")
    Exit Function
Unavailable:
    SavePptSourceRecovery = " Keep this presentation open and save a separate copy for inspection."
End Function

Private Function SavePptRecovery(ByRef snapshot As PptTextSnapshot) As String
    On Error GoTo Unavailable
    Dim payload As String
    payload = "{""source_text"":" & JsonEscape(snapshot.SourceText) & ",""raw_text"":" & JsonEscape(snapshot.RawText) & _
        ",""start"":" & CStr(snapshot.Start) & ",""fonts"":" & RecoveryValueJson(snapshot.Fonts) & _
        ",""paragraphs"":" & RecoveryValueJson(snapshot.Paragraphs) & "}"
    SavePptRecovery = SaveRecoveryPayload(payload, ".json")
    Exit Function
Unavailable:
    SavePptRecovery = SaveRecoveryPayload(snapshot.SourceText, ".txt")
End Function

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
    On Error GoTo 0
    SaveRecoveryPayload = " Recovery export failed. Keep this document open and save a separate copy for inspection."
End Function

Private Sub TagShapeMetadata( _
    ByVal shp As Object, _
    ByVal modeStr As String, _
    ByVal mathmlVal As String, _
    ByVal latexVal As String, _
    ByVal fontPt As Single, _
    ByVal depthPt As Single _
)
    Dim fontStr As String, depthStr As String
    fontStr = FormatSingleInvariant(fontPt)
    depthStr = FormatSingleInvariant(depthPt)

    On Error Resume Next
    shp.Tags.Add "EQNTIDE_FLAG", "1"
    shp.Tags.Add "EQNTIDE_MODE", modeStr
    shp.Tags.Add "EQNTIDE_MATHML", mathmlVal
    shp.Tags.Add "EQNTIDE_LATEX", latexVal
    shp.Tags.Add "EQNTIDE_FONT_PT", fontStr
    shp.Tags.Add "EQNTIDE_DEPTH_PT", depthStr
    shp.AlternativeText = "EqnTide:{""mode"":" & JsonEscape(modeStr) & _
                          ",""latex"":" & JsonEscape(latexVal) & _
                          ",""mathml"":" & JsonEscape(mathmlVal) & _
                          ",""font_pt"":" & fontStr & _
                          ",""depth_pt"":" & depthStr & "}"
    On Error GoTo 0
End Sub

Private Function TryReadEqnTidePictureMetadata( _
    ByVal shp As Object, _
    ByRef outMathml As String, _
    ByRef outLatex As String, _
    ByRef outFontPt As Single, _
    ByRef outDepthPt As Single, _
    ByRef outMode As String _
) As Boolean
    outMathml = ""
    outLatex = ""
    outFontPt = 18
    outDepthPt = 0
    outMode = ""

    Dim isEqn As Boolean
    Dim hasFontTag As Boolean
    Dim tagCount As Long
    Dim fontTagStr As String, depthTagStr As String
    tagCount = -1
    On Error Resume Next
    tagCount = shp.Tags.Count
    If tagCount <> 0 Then
        If shp.Tags("EQNTIDE_FLAG") = "1" Then isEqn = True
        outMathml = shp.Tags("EQNTIDE_MATHML")
        outLatex = shp.Tags("EQNTIDE_LATEX")
        If Len(outMathml) > 0 Or Len(outLatex) > 0 Then isEqn = True
        outMode = shp.Tags("EQNTIDE_MODE")
        fontTagStr = shp.Tags("EQNTIDE_FONT_PT")
        If Len(fontTagStr) > 0 Then
            hasFontTag = True
            outFontPt = ParseSingleInvariant(fontTagStr, 18)
        End If
        depthTagStr = shp.Tags("EQNTIDE_DEPTH_PT")
        If Len(depthTagStr) > 0 Then
            outDepthPt = ParseSingleInvariant(depthTagStr, 0)
        End If
    End If

    If Not isEqn Or Len(outMathml) = 0 Or Len(outLatex) = 0 Or Len(outMode) = 0 Or Not hasFontTag Then
        Dim alt As String
        alt = shp.AlternativeText
        Dim jsonPart As String
        jsonPart = ""
        If Left$(alt, 8) = "EqnTide:" Or Left$(alt, 8) = "EQNTIDE:" Then
            isEqn = True
            jsonPart = Mid$(alt, 9)
        ElseIf InStr(1, alt, "[eqntide-meta]", vbTextCompare) > 0 Then
            isEqn = True
            jsonPart = Mid$(alt, InStr(1, alt, "[eqntide-meta]", vbTextCompare) + Len("[eqntide-meta]"))
        ElseIf alt = "EqnTide equation" Then
            isEqn = True
        End If
        If Len(jsonPart) > 0 Then
            If Len(outMathml) = 0 Then outMathml = ExtractJsonField(jsonPart, "mathml")
            If Len(outLatex) = 0 Then outLatex = ExtractJsonField(jsonPart, "latex")
            If Len(outMode) = 0 Then outMode = ExtractJsonField(jsonPart, "mode")
            If Not hasFontTag Then outFontPt = ParseSingleInvariant(ExtractJsonField(jsonPart, "font_pt"), 18)
            If Len(depthTagStr) = 0 And outDepthPt = 0 Then outDepthPt = ParseSingleInvariant(ExtractJsonField(jsonPart, "depth_pt"), 0)
        End If
    End If
    On Error GoTo 0

    If outFontPt < 6 Or outFontPt > 200 Then outFontPt = 18
    TryReadEqnTidePictureMetadata = isEqn
End Function

Private Function IsShapeTextEmpty(ByVal shp As Object) As Boolean
    If shp Is Nothing Then Exit Function
    On Error Resume Next
    Dim zones As Object
    Set zones = shp.TextFrame2.TextRange.MathZones
    If Not zones Is Nothing Then
        If zones.Count > 0 Then Exit Function
    End If
    Dim clean As String
    clean = shp.TextFrame.TextRange.Text
    clean = Replace$(clean, vbCr, "")
    clean = Replace$(clean, vbLf, "")
    clean = Replace$(clean, Chr$(11), "")
    clean = Trim$(clean)
    IsShapeTextEmpty = (Len(clean) = 0)
    On Error GoTo 0
End Function

Private Sub DeleteShapeIfEmptyText(ByVal shp As Object)
    If IsShapeTextEmpty(shp) Then
        On Error Resume Next
        shp.Delete
        On Error GoTo 0
    End If
End Sub

' =========================================================================
' MathZone Readback & Replacement Helpers
' =========================================================================

Private Function FindMathZoneAtTextRange(ByVal parentShape As Object, ByVal selTr As Object) As Object
    On Error Resume Next
    Dim zones As Object
    Set zones = parentShape.TextFrame2.TextRange.MathZones
    If zones Is Nothing Then Exit Function
    If zones.Count = 0 Then Exit Function

    Dim selStart As Long, selEnd As Long
    selStart = selTr.Start
    selEnd = selStart + selTr.Length

    Dim idx As Long, mz As Object, mzStart As Long, mzEnd As Long
    For idx = 1 To zones.Count
        Set mz = parentShape.TextFrame2.TextRange.MathZones(idx, 1)
        mzStart = mz.Start
        mzEnd = mzStart + mz.Length
        If selTr.Length = 0 Then
            If selStart >= mzStart And selStart <= mzEnd Then
                Set FindMathZoneAtTextRange = mz
                Exit Function
            End If
        Else
            If mzEnd > selStart And mzStart < selEnd Then
                Set FindMathZoneAtTextRange = mz
                Exit Function
            End If
        End If
    Next idx
    On Error GoTo 0
End Function

Private Function ResolvePptMatchRange(ByVal fullTr As Object, ByVal expected As String, ByVal guessStart As Long, ByVal minStart As Long) As Object
    Dim matchLen As Long, maxLen As Long
    matchLen = Len(expected)
    maxLen = fullTr.Length
    If matchLen = 0 Or maxLen < matchLen Then Exit Function

    Dim probe As Object
    If guessStart >= minStart And guessStart + matchLen - 1 <= maxLen Then
        Set probe = fullTr.Characters(guessStart, matchLen)
        If probe.Text = expected Then
            Set ResolvePptMatchRange = probe
            Exit Function
        End If
    End If

    Dim pos As Long
    For pos = minStart To maxLen - matchLen + 1
        Set probe = fullTr.Characters(pos, matchLen)
        If probe.Text = expected Then
            Set ResolvePptMatchRange = probe
            Exit Function
        End If
    Next pos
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

' =========================================================================
' Bridge Token Auth, Target Sync, HTTP Client & JSON Helpers
' =========================================================================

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
            m_CachedBridgeToken = Trim$(Replace$(Replace$(ts.ReadAll, vbCr, ""), vbLf, ""))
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

Private Function WaitForBridgeReady(ByVal maxAttempts As Long) As Boolean
    Dim attempt As Long, http As Object, ready As Boolean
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
            WaitForBridgeReady = True
            Exit Function
        End If
        DoEvents
        ValidateNativeActionOwner
        SleepMs 150
    Next attempt
End Function

Private Function NewActionId(ByVal prefix As String) As String
    m_ActionSeq = m_ActionSeq + 1
    Randomize
    Dim tickMs As Long, randA As Long, randB As Long
    tickMs = CLng(Timer * 1000)
    randA = CLng(Rnd() * 65535)
    randB = CLng(Rnd() * 65535)
    NewActionId = prefix & "-" & Format$(Now, "yyyymmddhhnnss") & "-" & CStr(tickMs) & "-" & CStr(m_ActionSeq) & "-" & Right$("0000" & Hex$(randA), 4) & Right$("0000" & Hex$(randB), 4)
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

Private Function SendBridgePostJson( _
    ByVal endpointPath As String, _
    ByRef payload As String, _
    ByVal showHttpErrors As Boolean, _
    ByVal showConnectErrors As Boolean, _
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
        ElseIf (m_SnippetHttp.Status = 401 Or m_SnippetHttp.Status = 403) And attempt < 3 Then
            m_CachedBridgeToken = ""
            Set m_SnippetHttp = Nothing
            GoTo RetryNext
        Else
            If m_SnippetHttp.Status = 401 Or m_SnippetHttp.Status = 403 Then m_CachedBridgeToken = ""
            errKind = BRIDGE_ERR_HTTP
            errMsg = "Bridge Server returned HTTP " & m_SnippetHttp.Status & ": " & m_SnippetHttp.responseText
            If showHttpErrors Then
                MsgBox errMsg, vbExclamation, "EqnTide Bridge"
            End If
        End If
        Exit Function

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
                If Not WaitForBridgeReady(25) Then Exit For
            Else
                Exit For
            End If
        End If
    Next attempt

    errKind = BRIDGE_ERR_CONNECT
    errMsg = "Cannot connect to Bridge Server at " & targetUrl
    If showConnectErrors Then
        MsgBox errMsg & vbCrLf & _
               "Please ensure eqntide-desktop.exe (or start-server.bat) is running!", vbCritical, "EqnTide"
    End If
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
    ByRef errMsg As String, _
    Optional ByVal showConnectErrors As Boolean = True _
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
    If Not SendBridgePostJson("/analyze/latex", payload, False, showConnectErrors, respText, errKind, errMsg) Then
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
    If fontPt < 1 Or fontPt > 200 Then fontPt = 18
    Dim itemHead As String, itemTail As String
    itemHead = "{""id"":" & JsonEscape(itemId) & ",""data"":"
    itemTail = ",""from"":" & JsonEscape(fromFmt) & _
               ",""to"":" & JsonEscape(toFmt) & _
               ",""font_pt"":" & FormatSingleInvariant(fontPt) & "}"
    BuildBatchItemJson = itemHead & JsonEscape(dataStr) & itemTail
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
    If Not SendBridgePostJson("/convert/snippets", payload, False, True, respText, errKind, errMsg) Then
        Exit Function
    End If
    If Not ParseBatchConvertResponse(respText, results, resultCount) Then
        errKind = BRIDGE_ERR_HTTP
        errMsg = "Invalid JSON response from /convert/snippets"
        Exit Function
    End If
    If Not OrderBatchResults(sendItems, chunkCount, results, resultCount) Then
        CleanupBatchResultFiles results, 0, resultCount
        errKind = BRIDGE_ERR_HTTP
        errMsg = "Missing, duplicate or unexpected batch result IDs."
        Exit Function
    End If
    CallBridgeSnippets = True
End Function

Private Sub CleanupBatchResultFiles(ByRef results() As BatchSnippetResultItem, ByVal startIndex As Long, ByVal resultCount As Long)
    Dim idx As Long
    For idx = startIndex To resultCount - 1
        DeleteTempFileQuietly results(idx).EmfPath
        DeleteTempFileQuietly results(idx).PngPath
        DeleteTempFileQuietly results(idx).PptxPath
    Next idx
End Sub

Private Function CallBridgeSnippet( _
    ByRef dataStr As String, _
    ByVal fromFmt As String, _
    ByVal toFmt As String, _
    ByVal fontPt As Single, _
    ByVal showHttpErrors As Boolean, _
    ByRef errKind As Long, _
    ByRef errMsg As String, _
    Optional ByVal actionId As String = "", _
    Optional ByVal operation As String = "" _
) As String
    Dim payload As String
    payload = "{""data"":" & JsonEscape(dataStr) & _
              ",""from"":" & JsonEscape(fromFmt) & _
              ",""to"":" & JsonEscape(toFmt) & _
              ",""font_pt"":" & FormatSingleInvariant(fontPt) & _
              ",""source_app"":" & JsonEscape(SOURCE_APP)
    If Len(actionId) > 0 Then payload = payload & ",""action_id"":" & JsonEscape(actionId)
    If Len(operation) > 0 Then payload = payload & ",""operation"":" & JsonEscape(operation)
    payload = payload & "}"

    Dim respText As String
    If SendBridgePostJson("/convert/snippet", payload, showHttpErrors, True, respText, errKind, errMsg) Then
        CallBridgeSnippet = respText
    End If
End Function

Private Function IsAllowedBridgePreviewFile(ByVal filePath As String) As Boolean
    Dim normalized As String
    normalized = Trim$(filePath)
    If Len(normalized) = 0 Then Exit Function
    If InStr(1, normalized, "..", vbBinaryCompare) > 0 Then Exit Function
    normalized = Replace$(normalized, "/", "\")
    Dim sepPos As Long
    sepPos = InStrRev(normalized, "\")
    If sepPos <= 1 Then Exit Function
    Dim parentDir As String, parentName As String, fileName As String
    parentDir = LCase$(Left$(normalized, sepPos - 1))
    Dim parentSep As Long
    parentSep = InStrRev(parentDir, "\")
    If parentSep > 0 Then
        parentName = Mid$(parentDir, parentSep + 1)
    Else
        parentName = parentDir
    End If
    fileName = LCase$(Mid$(normalized, sepPos + 1))
    If parentName <> "previews" And Left$(parentName, 17) <> "eqntide-previews-" Then Exit Function
    If Left$(fileName, 8) <> "eqntide_" Then Exit Function
    If Right$(fileName, 4) <> ".emf" And Right$(fileName, 4) <> ".png" And Right$(fileName, 5) <> ".pptx" Then Exit Function
    IsAllowedBridgePreviewFile = True
End Function

Private Sub DeleteTempFileQuietly(ByVal filePath As String)
    If Not IsAllowedBridgePreviewFile(filePath) Then Exit Sub
    On Error Resume Next
    Dim fso As Object
    Set fso = GetPptFso()
    If fso.FileExists(filePath) Then fso.DeleteFile filePath, False
    On Error GoTo 0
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

Private Function NormalizeJsonNumberText(ByVal rawText As String) As String
    Dim cleaned As String
    cleaned = Trim$(rawText)
    If Left$(cleaned, 1) = "." Then
        cleaned = "0" & cleaned
    ElseIf Left$(cleaned, 2) = "-." Then
        cleaned = "-0." & Mid$(cleaned, 3)
    ElseIf Left$(cleaned, 2) = "+." Then
        cleaned = "0." & Mid$(cleaned, 3)
    ElseIf Left$(cleaned, 1) = "+" Then
        cleaned = Mid$(cleaned, 2)
    End If
    NormalizeJsonNumberText = cleaned
End Function

Private Function FormatSingleInvariant(ByVal num As Single) As String
    FormatSingleInvariant = NormalizeJsonNumberText(Replace$(CStr(num), ",", "."))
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
