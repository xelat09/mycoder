; Brackets stack-match; `do` blocks are named constructs, a bare `fn` in an ERROR body is a
; half-typed anonymous function.
"(" @indent
")" @outdent
"[" @indent
"]" @outdent
"{" @indent
"}" @outdent

(do_block) @construct
(anonymous_function) @construct

(ERROR "fn" @indent)
(ERROR "do" @indent)

"else" @branch
"rescue" @branch
"catch" @branch
"after" @branch
"end" @branch
