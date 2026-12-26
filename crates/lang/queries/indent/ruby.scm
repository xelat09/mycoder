; Brackets stack-match; Ruby's block constructs are named nodes (many are literally named
; `if`, `class`, …). An ERROR body with a bare opener keyword is a half-typed construct.
"(" @indent
")" @outdent
"[" @indent
"]" @outdent
"{" @indent
"}" @outdent

(method) @construct
(singleton_method) @construct
(class) @construct
(singleton_class) @construct
(module) @construct
(if) @construct
(unless) @construct
(while) @construct
(until) @construct
(for) @construct
(case) @construct
(case_match) @construct
(begin) @construct
(do_block) @construct

(ERROR "if" @indent)
(ERROR "unless" @indent)
(ERROR "def" @indent)
(ERROR "class" @indent)
(ERROR "module" @indent)
(ERROR "while" @indent)
(ERROR "until" @indent)
(ERROR "for" @indent)
(ERROR "case" @indent)
(ERROR "begin" @indent)

"elsif" @branch
"else" @branch
"when" @branch
"rescue" @branch
"ensure" @branch
"in" @branch
"end" @branch
