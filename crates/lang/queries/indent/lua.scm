; Brackets stack-match; block constructs are named nodes. Half-typed blocks are ERROR bodies
; with the opener keyword as their first child (anchored with `.`).
"(" @indent
")" @outdent
"[" @indent
"]" @outdent
"{" @indent
"}" @outdent

(if_statement) @construct
(for_statement) @construct
(while_statement) @construct
(repeat_statement) @construct
(do_statement) @construct
(function_declaration) @construct
(function_definition) @construct

(ERROR . "if" @indent)
(ERROR . "while" @indent)
(ERROR . "for" @indent)
(ERROR . "function" @indent)
(ERROR . "repeat" @indent)
(ERROR . "do" @indent)

"else" @branch
"elseif" @branch
"until" @branch
"end" @branch
