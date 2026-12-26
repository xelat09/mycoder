; Structural brackets: one level each; the planner stack-matches the pairs.
; (TOML has no paren nodes — tables are headers and arrays/inline tables use [] and {}.)
"[" @indent
"]" @outdent
"{" @indent
"}" @outdent
