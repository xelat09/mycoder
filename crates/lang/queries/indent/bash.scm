; Only braces stack-match (test `[ ]`, `$( )` and `case` items must not indent). Constructs
; carry missing zero-width closers while half-typed; a bare opener inside an ERROR body is a
; half-typed command.
"{" @indent
"}" @outdent

(if_statement) @construct
(for_statement) @construct
(c_style_for_statement) @construct
(while_statement) @construct
(case_statement) @construct

(ERROR "if" @indent)
(ERROR "for" @indent)
(ERROR "while" @indent)
(ERROR "case" @indent)

"then" @branch
"do" @branch
"else" @branch
"elif" @branch
"fi" @branch
"done" @branch
"esac" @branch
