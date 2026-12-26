; Brackets stack-match; CASE…END blocks stack-match through their keywords. A missing
; zero-width keyword_end (half-typed CASE) is skipped, keeping the block open.
"(" @indent
")" @outdent

(keyword_case) @indent
(keyword_end) @outdent
