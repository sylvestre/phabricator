"""Writes syntax_input.json, the cases of ../oracle/syntax.php: files and
code in a range of languages, highlighted by PHP's engine with and without
Pygments. Run it from this directory: python3 syntax_input.py"""

import base64
import json

C = """#include <stdio.h>
/* A comment with <tags> & "quotes" */
int main(int argc, char **argv) {
  printf("hello %s\\n", argv[0]); // done
  return 0;
}
"""
RUST = """use std::fmt;

/// Docs with `code`.
pub fn x<'a>(s: &'a str) -> Option<&'a str> {
    let r = r#"raw "string""#;
    if s.is_empty() { None } else { Some(s) }
}
"""
PYTHON = """#!/usr/bin/env python3
import os

def f(x: int) -> str:
    \"\"\"Doc.\"\"\"
    match x:
        case 1:
            return f"{x!r}"
    return 'é' + "\\t"
"""
JS = """// @flow
const x = { a: 1, "b": [2, 3] };
export default async function f(y) {
  return `template ${y}` + /re[g]ex/g.source;
}
class A extends B { #p = 1; }
"""
TS = """interface X<T> { a: T; readonly b?: string }
type U = X<number> | null;
let v: U = null as any;
"""
JAVA = """package org.mozilla;

public final class A<T> implements B {
  @Override
  public String toString() { return "A" + 1L; }
}
"""
KOTLIN = """package org.mozilla.fenix

data class X(val a: Int = 0) {
    fun f(): String = "x${a}"
}
"""
GO = """package main

import "fmt"

func main() {
\tfmt.Println("hi", 0x1F)
}
"""
RUBY = """class A < B
  def x(y = nil)
    puts "#{y}" if y
  end
end
"""
PHP_TAG = """<?php

final class A extends B {
  public function x($y) {
    return "{$y}" . 'z';
  }
}
"""
PHP_FRAGMENT = """$x = "<?xml version=1.0?>";
echo $x;
"""
SHELL = """#!/bin/bash
set -e
for f in *.txt; do
  echo "$f" | grep -q 'x' && exit 1
done
"""
JSON = """{
  "a": [1, 2.5, true, null],
  "b": {"c": "d\\u00e9"}
}
"""
YAML = """# comment
key: value
list:
  - a
  - "b"
nested: {x: 1}
"""
TOML = """[package]
name = "x"
version = "0.1.0"

[dependencies]
serde = { version = "1", features = ["derive"] }
"""
XML = """<?xml version="1.0" encoding="UTF-8"?>
<!-- comment -->
<root a="1"><child>text &amp; more</child></root>
"""
HTML = """<!DOCTYPE html>
<html>
<head><style>body { color: red; }</style></head>
<body onload="f()"><script>var x = 1 < 2;</script></body>
</html>
"""
CSS = """@media (max-width: 600px) {
  .a > b::before { content: "x"; color: #fff !important; }
}
"""
DIFF = """diff --git a/x b/x
--- a/x
+++ b/x
@@ -1,2 +1,2 @@
-old
+new
 same
"""
SQL = """SELECT a, COUNT(*) FROM t WHERE b = 'x' AND c > 1
GROUP BY a ORDER BY 2 DESC; -- comment
"""
IDL = """interface Foo : Bar {
  [Throws] attribute DOMString name;
  undefined doIt(optional long x = 0);
};
"""
MAKEFILE = """all: x
\t$(CC) -o $@ $^

.PHONY: all
"""
MD = """# Title

Some *emphasis* and `code`.

- item
"""
INI = """[section]
key=value ; comment
"""
FTL = """hello = Hello, { $name }!
"""
REMARKUP = """@title Diviner

= Header =

**bold** and //italic// and `mono`, @{class:Foo}.

  indented **not**
"""
UNICODE = "x = '日本語 ✓ 😀'\n"

cases = []


def case(name, source, filename=None, language=None):
    if isinstance(source, str):
        source = source.encode()
    for pygments in (True, False):
        cases.append({
            "name": name + (" (pygments)" if pygments else ""),
            "filename": filename,
            "language": language,
            "source": base64.b64encode(source).decode(),
            "pygments": pygments,
        })


case("c", C, filename="dom/a.c")
case("cpp", C, filename="dom/a.cpp")
case("header", C, filename="dom/a.h")
case("rust", RUST, filename="src/lib.rs")
case("python", PYTHON, filename="python/mach/x.py")
case("python, no extension", PYTHON, filename="mach")
case("javascript", JS, filename="a/b.js")
case("module", JS, filename="a/b.mjs")
case("jsm", JS, filename="a/b.sys.jsm")
case("jsx", JS, filename="a/b.jsx")
case("typescript", TS, filename="a/b.ts")
case("java", JAVA, filename="A.java")
case("kotlin", KOTLIN, filename="X.kt")
case("go", GO, filename="main.go")
case("ruby", RUBY, filename="a.rb")
case("php with a tag", PHP_TAG, filename="a.php")
case("php fragment", PHP_FRAGMENT, filename="a.php")
case("shell", SHELL, filename="a.sh")
case("json", JSON, filename="a.json")
case("arcconfig", JSON, filename=".arcconfig")
case("yaml", YAML, filename="a.yml")
case("yaml long", YAML, filename="a.yaml")
case("toml", TOML, filename="Cargo.toml")
case("xml", XML, filename="a.xml")
case("html", HTML, filename="a.html")
case("htm", HTML, filename="a.htm")
case("xhtml", HTML, filename="a.xhtml")
case("css", CSS, filename="a.css")
case("scss", CSS, filename="a.scss")
case("diff", DIFF, filename="a.diff")
case("patch", DIFF, filename="a.patch")
case("sql", SQL, filename="a.sql")
case("webidl", IDL, filename="Foo.webidl")
case("idl", IDL, filename="nsIFoo.idl")
case("makefile", MAKEFILE, filename="Makefile")
case("makefile.in", MAKEFILE, filename="Makefile.in")
case("mozbuild", PYTHON, filename="moz.build")
case("markdown", MD, filename="README.md")
case("ini", INI, filename="a.ini")
case("fluent", FTL, filename="a.ftl")
case("text", "a <b> & 'c'\n", filename="a.txt")
case("no extension", "a <b>\n", filename="README")
case("unknown lexer", "a <b>\n", filename="a.nosuchlexer")
case("zero", "a <b>\n", filename="a.0")
case("bare carriage return", "a = 1\rb = 2\n", filename="a.py")
case("crlf", "a = 1\r\nb = 2\r\n", filename="a.py")
case("empty", "", filename="a.py")
case("one line, no newline", "x = 1", filename="a.py")
case("blank lines", "\n\n\nx\n\n", filename="a.c")
case("tabs", "\tint x;\n\t\treturn;\n", filename="a.c")
case("unicode", UNICODE, filename="a.py")
case("not utf-8", b"x = '\xe9'\n", filename="a.py")
case("not utf-8, text", b"x = '\xe9'\n", filename="a.txt")
case("guessed shebang", SHELL)
case("guessed php", PHP_TAG)
case("guessed diff", DIFF)
case("guessed console", "$ ls -la\nfile\n")
case("nothing to guess", "hello <world>\n")
case("remarkup", REMARKUP, language="remarkup")
case("diviner", REMARKUP, language="diviner")
case("rainbow", "ab c\nd é\n", language="rainbow")
case("invisible", "a\tb\x01\n", language="invisible")
case("language py", PYTHON, language="py")
case("language R", "x <- c(1, 2)\n", language="R")
case("language r", "x <- c(1, 2)\n", language="r")
case("language html", HTML, language="html")
case("language console", "$ ls\nfile\n", language="console")

with open("syntax_input.json", "w") as out:
    json.dump(cases, out, indent=1)
    out.write("\n")
