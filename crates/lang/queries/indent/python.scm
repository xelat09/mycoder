; Brackets stack-match; suite openers are named constructs; branch keywords align with
; their construct on suffix outdent.
"(" @indent
")" @outdent
"[" @indent
"]" @outdent
"{" @indent
"}" @outdent

(if_statement) @construct
(for_statement) @construct
(while_statement) @construct
(try_statement) @construct
(with_statement) @construct
(function_definition) @construct
(class_definition) @construct
(match_statement) @construct
(case_clause) @construct

(else_clause "else" @branch)
(elif_clause "elif" @branch)
(except_clause "except" @branch)
(finally_clause "finally" @branch)

; A clause keyword typed at the wrong indentation parses inside an ERROR body.
(ERROR "else" @branch)
(ERROR "elif" @branch)
(ERROR "except" @branch)
(ERROR "finally" @branch)
