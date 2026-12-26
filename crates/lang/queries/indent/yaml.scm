; Only flow brackets stack-match; block structure comes from the named pair/item nodes
; (open while their value is still empty, i.e. the line ends on `:` or a bare `-`).
"[" @indent
"]" @outdent
"{" @indent
"}" @outdent

(block_mapping_pair) @construct
(block_sequence_item) @construct
