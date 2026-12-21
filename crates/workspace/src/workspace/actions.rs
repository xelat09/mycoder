//! Workspace actions (the `workspace::*` action namespace).

use crate::workspace::*;

actions!(
    workspace,
    [
        FileFinder,
        ProjectSwitcher,
        ProjectSearch,
        // ⌘F in-buffer search / ⌥⌘F with replace (M10).
        BufferSearch,
        BufferReplace,
        ThemeSelector,
        // ⌘K⌘C project color picker (Peacock extension).
        ProjectColor,
        ToggleTerminal,
        // Open a terminal as an editor-area tab / move the front terminal from the bottom dock into the editor area (O24).
        NewTerminalTab,
        MoveTerminalToEditor,
        // Callable-from-anywhere terminal (not tied to a project, floats, ⌃`, O24 / C13).
        ToggleFloatingTerminal,
        // Conflict resolution (caret conflicts: current side / incoming side / both, next, cancel; O19 / E05).
        ResolveConflictOurs,
        ResolveConflictTheirs,
        ResolveConflictBoth,
        NextConflict,
        AbortMergeOrRebase,
        // View the current / original / incoming sides of a caret conflict side by side (O19 / E05).
        ShowConflictSideBySide,
        GoToDefinition,
        TriggerCompletion,
        // Show hover via a key (same popup as mouse dwell; ⌘K ⌘I = VSCode-compatible).
        ShowHover,
        // Navigation history (⌃- back / ⌃⇧- forward, M10-11).
        NavigateBack,
        NavigateForward,
        // ⌃G line jump (M10-12).
        GoToLine,
        // Format (⌥⇧F, M11) and save (⌘S = the hook point for format-on-save).
        Format,
        SaveActive,
        // rename (F2, M11).
        Rename,
        // ⌘I inline editing (selection + instruction → in-place diff → accept/reject, M12-8).
        InlineEdit,
        // Todo board (.mycoder/todos.md, M12-10).
        ToggleTodoBoard,
        // Fleet herd sidebar (status list, M14).
        // Fleet mode (full screen = herd + lineage graph + grid + news, M14).
        ToggleFleet,
        /// Go to Captain's conversation (⌘0, FLEET §7). If no Captain is appointed, go to the settings home.
        FocusCaptain,
        // In solo mode, make only the AI panel full-screen (2026-07-27). Fold both editor and explorer
        // into a single chat screen = a surface for "hand everything to AI without opening files".
        ToggleAgentFullScreen,
        // Control tab (dashboard at the center of Fleet, FLEET-CONTROL-PLAN P3). Opens together with Fleet mode.
        // Control: jump into the head of the action-needed queue (⏎, P3).
        ControlNext,
        NewTask,
        StageOne,
        StageTwo,
        StageThree,
        ToggleLineage,
        // ⌘⇧P command palette (M13).
        CommandPalette,
        // ⌘K⌘S keyboard shortcut list (generated from the default keymap; read-only overlay).
        ShortcutSheet,
        // Bug report (opens a new GitHub issue with environment info, M13 release prep).
        ReportBug,
        // Open the log folder in the OS file manager (Help menu, O27 / H29).
        OpenLogs,
        // Open settings (⌘, / "Settings…" menu, M13 menu bar).
        OpenSettings,
        // Open the user's settings.json in an editor tab (settings button / palette; direct route to the source of truth).
        OpenSettingsJson,
        // Open Recent… (launches the launcher. Enter = rail / ⌘⏎ = new window, M13 menu bar).
        OpenRecent,
        // Open… (native folder picker, M13 menu bar).
        OpenDialog,
        // About modal ("About mycoder" menu; icon + version + update check).
        About,
        // Usage stats (date × agent tokens and cost, last 30 days, O11).
        UsageStats,
        // Usage popover (same as the statusbar chip. Since the chip is hidden when there is no value,
        // it also serves as the entry point for Codex, which does not report via ACP, O11).
        ShowUsageLimits,
        // Copy the open file's `path:line` (or `path:10-14` for a range) (⌘⌥C, O26).
        CopyPathWithLine,
        // Add the selected lines to the Agent panel input as `path:line` plus an excerpt (⌥⌘K, no send; O29 / D04).
        QuoteSelectionInThread,
        // Close all tabs (⌘K ⌘W; keeps unsaved tabs, O26).
        CloseAllTabs,
        // Pin / unpin the active tab (⌘K ⇧⏎, O26).
        TogglePinTab,
        // Open the current file in an external editor / terminal (palette, O26).
        OpenInVsCode,
        OpenInCursor,
        OpenInZed,
        OpenInTerminal,
        // Ports of dev servers running inside mycoder (open / stop, O5).
        ShowPorts,
        // Notification history (same list as the titlebar bell, O13).
        ShowInbox,
        // Resources (memory of mycoder and child processes, per project, O22).
        ShowResources,
        // Cleanup (end all Tasks in the current repository / delete worktrees, O22).
        ShowCleanup,
        // Fleet sidebar's ⌘⌫ / Delete: mark the selected Task (or the front one) and open cleanup (O21, A26).
        CleanupTask,
        // Standard macOS app/window actions (for the menu bar, M13; handlers live at the workspace root).
        Hide,
        HideOthers,
        ShowAll,
        Minimize,
        Zoom,
        // Text-only zoom (Ctrl+Alt+= / Ctrl+Alt+- / Ctrl+Alt+0): scales the text sizes, not the layout.
        ZoomIn,
        ZoomOut,
        ZoomReset,
        // Thread history (past thread list → restore, #5 / agents' past conversations, full-text search, O15).
        ThreadHistory,
        // Continue the current thread in a new session (O15, palette).
        ContinueInNewSession,
        // Code actions (⌘., M11) and find references (⇧F12, M11).
        FindReferences,
        // Centered quick-tools gallery — the one code-actions surface (⌘' / ⌘. / statusbar wrench).
        ToolsLauncher,
        // Diff tab (HEAD vs buffer, M11-9) and hunk navigation (F7, M11-9).
        OpenDiff,
        // Change review (all worktree changes on one screen, palette "Git: Review changes").
        OpenReview,
        NextHunk,
        PrevHunk,
        // F3 / Shift+F3: step through the project-search results and open them.
        NextSearchMatch,
        PrevSearchMatch,
        // Symbols (⌘⇧O outline / ⌘T workspace, M11) and diagnostic navigation (F8, M11).
        OutlineSymbols,
        WorkspaceSymbols,
        NextDiagnostic,
        PrevDiagnostic,
        DiagnosticsPanel,
        SplitRight,
        ToggleGitPanel,
        CloseTab,
        RestoreClosedTab,
        NewThread,
        // Start a new thread with a chosen agent (B28). Order matches editor_area::tabs::AGENT_THREAD_LABELS.
        // No default key (bind your preferred key in keymap.json).
        NewThreadClaudeCode,
        NewThreadCodex,
        NewThreadCopilot,
        NewThreadQwenCode,
        NewThreadOpenCode,
        NewThreadKimi,
        NewThreadGrok,
        // Switch editor tabs (⌘{ / ⌘} = ⌘⇧[ / ⌘⇧]). M10 multi-tab.
        SelectNextTab,
        SelectPrevTab,
        // Switch AI thread tabs (Chrome-style; ⌘⌥←→ / ⌃Tab).
        SelectNextThread,
        SelectPrevThread,
        // Open the active (project, branch) in a new window (⌘⇧N, window model §5).
        // The original ROADMAP assumed ⌘⏎, but it conflicts with the composer's agent::SubmitPrompt,
        // so we changed to the conventional ⌘⇧N (⌘⏎ in the Editor context remains submit).
        NewWindow,
        // Switch to project N on the rail (⌘1..9). Switching within a window = window model §5.
        ActivateProject1,
        ActivateProject2,
        ActivateProject3,
        ActivateProject4,
        ActivateProject5,
        ActivateProject6,
        ActivateProject7,
        ActivateProject8,
        ActivateProject9,
        NextProject,
        PrevProject,
        // Chat mode (`docs/CHAT.md`). A conversation surface not tied to a project.
        ToggleChat,
        NewChat,
        // Undo one explorer file operation (⌘Z, only in the Explorer context, H30).
        UndoFileOperation,
        // GitHub pull-request review queue (P6 D1): open the picker filtered by review state.
        ReviewPullsRequested,
        ReviewPullsAssigned,
        ReviewPullsAuthored,
    ]
);
