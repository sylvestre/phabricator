<?php

// Writes jsonlint.json: the message PhabricatorJSONDocumentEngine shows over
// texts it can't format (phutil_json_decode(), PhutilJSONParser's JsonLint,
// then json_decode($raw, false)), or null when it formats them, for the
// tests of src/files/jsonlint.rs and src/files/engines.rs. The texts are
// written by hand, then made up from JSON's tokens with a fixed seed.
// Arcanist must be checked out next to the repository, or in ARCANIST_ROOT
// (PHABRICATOR_ROOT names the repository when the script runs elsewhere,
// like PHP's container):
//
//   ARCANIST_ROOT=/path/to/arcanist \
//     php rust/crates/phab-web/tests/oracle/jsonlint.php \
//     > rust/crates/phab-web/tests/oracle/jsonlint.json

$root = getenv('PHABRICATOR_ROOT');
if (!$root) {
  $root = dirname(__DIR__, 5);
}
$arcanist = getenv('ARCANIST_ROOT');
if (!$arcanist) {
  $arcanist = dirname($root).'/arcanist';
}

require_once $arcanist.'/support/init/init-script.php';
phutil_load_library($arcanist.'/src');

// The engine's newDocumentContent(), its messages only.
function oracle_json_message($raw_data) {
  try {
    $data = phutil_json_decode($raw_data);
    $data = json_decode($raw_data, false);
    if (!$data) {
      throw new Exception(
        'Unable to parse this document as JSON: '.
        'Failed to "json_decode(...)" JSON document after successfully '.
        'decoding it with "phutil_json_decode(...).');
    }
    return null;
  } catch (PhutilJSONParserException $ex) {
    return 'This document is not valid JSON: '.$ex->getMessage();
  } catch (Exception $ex) {
    return $ex->getMessage();
  }
}

$texts = array(
  '',
  ' ',
  "\n",
  '0',
  '5',
  '-1.5e3',
  '"x"',
  'null',
  'true',
  'false',
  '"'.str_repeat('a', 1030).'"',
  '"'.str_repeat('a', 1021).'"',
  '"'.str_repeat('a', 1022).'"',
  '[]',
  '{}',
  '[0',
  '[1',
  '{"a":0',
  '{"a":1',
  '[1,]',
  '[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, ]',
  "{\n  \"a\": 1,\n  \"b\": 2,\n}\n",
  '{,}',
  '{"a"}',
  '{"a":}',
  '["a" "b"]',
  "{'a': 1}",
  "['a']",
  '{"a": "b\\c"}',
  '{"a": "b\\qc"}',
  '["\\x"]',
  '{"a": "unterminated}',
  "{\"a\": \"multi\nline\"}",
  '["\\u12"]',
  "// A comment\n{\"a\": 1}\n",
  "/* A comment */\n{\"a\": 1}\n",
  "{\n  // A comment\n  \"a\": 1\n}\n",
  "{\n  \"a\": 1, // A comment\n  \"b\": 2\n}\n",
  "\xEF\xBB\xBF{\"a\": 1}",
  "{\"a\": 1, \"a\": 2,}",
  "{\"a\": null, \"a\": 2,}",
  "{\"a\": 1, \"b\": null, \"b\": 3, \"a\": 2,}",
  "{\"a^\\n\": 1, \"a^\\n\": 2,}",
  "{\"\\u00e9\": 1, \"\\u00e9\": 2,}",
  "{\"\\u0000\": 1, \"\\u0000\": 2,}",
  "{\"\\ud800\": 1, \"\\ud800\": 2,}",
  "{\"\\uD83D\\uDE00\": 1, \"\\uD83D\\uDE00\": 2,}",
  "{\"\\uffff\\ufdef\\u00a0\\u009f\\u0020\\u000a\\u000d\\u0009\\ue000\\ud7ff\": 1, \"\\uffff\\ufdef\\u00a0\\u009f\\u0020\\u000a\\u000d\\u0009\\ue000\\ud7ff\": 2,}",
  "{\"\\u001f\\u007f\\u0080\\ufffe\\ufdd0\": 1, \"\\u001f\\u007f\\u0080\\ufffe\\ufdd0\": 2,}",
  "{\"\\\"\\\\\\/\\b\\f\\n\\r\\t\": 1, \"\\\"\\\\\\/\\b\\f\\n\\r\\t\": 2,}",
  '["\\ud800"]',
  '{"a": "\\ud800"}',
  '"\\ud800"',
  '{"\\u0000a": 1}',
  '01',
  '[01]',
  '[1.]',
  '[-]',
  '[.5]',
  '[1e]',
  '[+1]',
  '[NaN]',
  '[Infinity]',
  '[truex]',
  '[nul]',
  '[1e400]',
  "\x0b{}",
  "\x0c[1]",
  "{\r\n  \"a\": 1\r\n  \"b\": 2\r\n}\r\n",
  "{\n\t\"a\": [\n\t\t1,\n\t\t2\n\t]\n\t\"b\": 3\n}",
  "[\n\n\n  1\n  2]",
  "[\"\xC3\xA9\xC3\xA9\xC3\xA9\" \"x\"]",
  "{\"key\": \"value\"} trailing",
  "{\"key\": \"value\"}}",
  '[[[[[[[[[[1]]]]]]]]]]]',
  '[[[[[[[[[[1]]]]]]]]]',
  "Plain text, which is not JSON.\nA second line.\n",
  "# A README\n\nSome text.\n",
  "key: value\nother: 2\n",
  '{"a": [1, 2, {"b": [true, false, null]}], "c": "d"} x',
  '{"a": 1 "b": 2}',
  "[1, 2\n, 3,\n]",
  '{"long key past the window": "a long value past the window", }',
  '{"x": "a\\"b"',
  "{\"x\": \"a\\\"b\n\"}",
  '["abc\\',
  "[\"\\\\\"]x",
  '[1 2]',
  '[true false]',
  '{"a":1}{"b":2}',
  '[1]0',
  ': 1',
  ',',
  ']',
  '}',
);

// Texts made up from JSON's tokens and a few mistakes, with a fixed seed.
$pieces = array(
  '{', '}', '[', ']', ',', ':', ' ', "\n", '"a"', '"b"', '"a"', '1', '0',
  '-2.5', 'true', 'false', 'null', "'q'", '"\\n"', '"\\u00e9"', '//',
  'x', '"', '\\', "\t", '"k\\q"', '01', '1e5',
);
mt_srand(20261226);
for ($ii = 0; $ii < 600; $ii++) {
  $length = mt_rand(1, 14);
  $text = '';
  for ($jj = 0; $jj < $length; $jj++) {
    $text .= $pieces[mt_rand(0, count($pieces) - 1)];
  }
  $texts[] = $text;
}

$cases = array();
$seen = array();
foreach ($texts as $text) {
  if (isset($seen[$text])) {
    continue;
  }
  $seen[$text] = true;
  $message = oracle_json_message($text);
  $case = array('text' => base64_encode($text));
  if ($message === null || phutil_is_utf8($message)) {
    $case['message'] = $message;
  } else {
    // htmlspecialchars() refuses it: the page would show nothing.
    $case['message_base64'] = base64_encode($message);
  }
  $cases[] = $case;
}

echo json_encode($cases, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES)."\n";
