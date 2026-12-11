(object_reference
  name: (identifier) @type)

(invocation
  (object_reference
    name: (identifier) @function.call))

(relation
  alias: (identifier) @variable)

(pivot
  alias: (identifier) @variable)

(unpivot
  alias: (identifier) @variable)

(field
  name: (identifier) @field)

(path_expression
  key: (identifier) @field)

(term
  alias: (identifier) @variable)

(rename_columns
  name: (identifier) @field)

(rename_columns
  alias: (identifier) @variable)

(literal) @string
(comment) @comment @spell
(marginalia) @comment

((literal) @number
   (#match? @number "^[-+]?[0-9]+$"))

((literal) @float
  (#match? @float "^[-+]?[0-9]*\\.[0-9]*$"))

(parameter) @parameter

(named_argument
  name: (identifier) @parameter)

(double) @type.builtin
(op_other) @operator
(op_unary_other) @operator
"+" @operator
"-" @operator
"*" @operator
"/" @operator
"%" @operator
"^" @operator
":=" @operator
"=>" @operator
"=" @operator
"<" @operator
"<=" @operator
"!=" @operator
">=" @operator
">" @operator
"<>" @operator
"(" @punctuation.bracket
")" @punctuation.bracket
";" @punctuation.delimiter
"," @punctuation.delimiter
"." @punctuation.delimiter
