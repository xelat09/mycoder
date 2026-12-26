; Keyword leaves open/close levels directly; `elseif`/`else` pop the previous arm and open
; their own (outdent applies before indent on the same range).
(if) @indent
(endif) @outdent
(foreach) @indent
(endforeach) @outdent
(while) @indent
(endwhile) @outdent
(function) @indent
(endfunction) @outdent
(macro) @indent
(endmacro) @outdent
(block) @indent
(endblock) @outdent

(elseif) @outdent
(elseif) @indent
(elseif) @branch
(else) @outdent
(else) @indent
(else) @branch
