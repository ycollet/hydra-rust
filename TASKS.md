# Standalone sidebar improvements

These tasks improve the right-side panel without changing rendering behavior.
The panel already supports resizing and vertical scrolling.
Start with section organization, essential controls, playback state, and scene-bank controls.

## High priority

- [ ] **Organize sections:** group controls into Playback, Scenes, Parameters, Audio, Sources, Editor, and Advanced.
  Make sections collapsible.
  Example: collapse Editor settings while adjusting live parameters.
- [ ] **Keep essential controls visible:** place a compact toolbar outside the scrolling area.
  Include evaluation, playback, and viewer access.
  Example: open the gallery without scrolling past sixty-four parameters.
- [ ] **Expose playback state:** show speed, pause/resume, and a reset-to-normal-speed action.
  Make persistent speed changes visible.
  Example: spot a retained speed of `0.5` and restore it to `1`.
- [ ] **Improve scene-bank controls:** add a visible bank selector, scene names, and explicit Recall/Save actions.
  Keep existing keyboard shortcuts and Shift-click behavior available.
  Example: save a scene using the mouse without needing a modifier key.
- [ ] **Clarify scripting mode:** replace the JavaScript checkbox with a Rhai/JavaScript selector.
  Distinguish the selected language from the currently running language.
  Example: show that JavaScript is selected while Rhai remains active until evaluation succeeds.

## Medium priority

- [ ] **Organize parameter controls:** add filtering, favorites, and individual resets.
  Preserve existing live updates without shader recompilation.
  Example: pin Frequency above twenty other parameters and reset only its value.
- [ ] **Compact output previews:** offer a two-column grid using existing output textures.
  Let clicking a preview select its output without reevaluating the script.
  Example: display `o2` while keeping playback time and feedback unchanged.
- [ ] **Consolidate audio status:** group input activity, frequency levels, onset, and estimated tempo.
  Do not start capture merely because the panel opens.
  Example: inspect an active microphone's levels beside its gain control.
- [ ] **Simplify source status:** collapse inactive source information.
  Keep active cameras, screen capture, errors, and stop controls easy to find.
  Example: stop an active `s1` screen capture without expanding unrelated camera details.
- [ ] **Remember layout preferences:** save preferred width, collapsed sections, and pinned controls.
  Provide a layout reset action.
  Example: reopen the application with Parameters expanded and Advanced collapsed.
- [ ] **Make shortcuts contextual:** show platform-correct shortcuts from the actual bindings.
  Hide actions unavailable in the selected scripting mode.
  Example: omit the formatting shortcut when JavaScript mode is selected.

## Supporting checks

- [ ] **Extend interface regression tests:** cover short windows, large interface scaling, long parameter names, and keyboard navigation.
  Verify that essential controls remain visible and reachable.
  Example: navigate every bank slot in an 800-by-600 window without clipped buttons.
