<?php

// Writes compiler.json and stems.tsv.gz: what PHP's query compiler, stemmer
// and ngram engine make of queries and words, for tests/compiler.rs. It
// needs all of Phabricator (mbstring, libphutil), so it runs in the PHP
// container, with a word list as its argument (the Debian `wamerican` and
// `wfrench` lists were used):
//
//   docker cp rust/crates/apps/search/tests/oracle/compiler.php \
//     phabricator-phabricator-1:/tmp/compiler.php
//   cat /usr/share/dict/american-english /usr/share/dict/french \
//     | docker exec -i phabricator-phabricator-1 \
//       php /tmp/compiler.php /tmp/compiler-out
//   docker cp phabricator-phabricator-1:/tmp/compiler-out/compiler.json \
//     rust/crates/apps/search/tests/oracle/
//   docker cp phabricator-phabricator-1:/tmp/compiler-out/stems.tsv.gz \
//     rust/crates/apps/search/tests/oracle/
//
// The word list comes on standard input; the queries are generated here
// (`mt_srand()` keeps them the same from run to run).

require_once '/app/phabricator/scripts/init/init-script.php';

$out = $argv[1];
if (!is_dir($out)) {
  mkdir($out, 0777, true);
}

mt_srand(20261221);

// Stems of every word, as typed (with capitals) and lowercased, and
// stemToken() of multi-word strings as the ngram join builds them.
$stemmer = new PhutilSearchStemmer();
$words = array();
while (($line = fgets(STDIN)) !== false) {
  $line = rtrim($line, "\r\n");
  if (!strlen($line) || !phutil_is_utf8($line)) {
    continue;
  }
  $words[$line] = true;
  $words[strtolower($line)] = true;
}
$words = array_keys($words);
$words = array_map('strval', $words);
for ($ii = 0; $ii < 2000; $ii++) {
  $a = $words[mt_rand(0, count($words) - 1)];
  $b = $words[mt_rand(0, count($words) - 1)];
  $words[] = $a.' '.$b;
}

$stems = array();
foreach ($words as $word) {
  if (strpos($word, "\t") !== false) {
    continue;
  }
  $stems[] = $word."\t".$stemmer->stemToken($word);
}
file_put_contents(
  $out.'/stems.tsv.gz',
  gzencode(implode("\n", $stems)."\n", 9));

// Queries: hand-written ones, then random sequences of pieces.
$queries = array(
  '',
  ' ',
  'a',
  'crash',
  'crashes reporter',
  'title:crash',
  'title:a b c',
  'title:a "b c" d',
  'title:"a" b',
  'body:- title:x',
  'title:- title:x',
  'title:~ body:-',
  '-crash',
  '~crash',
  '=crash',
  '+crash',
  '--crash',
  '-~crash',
  '"crash',
  '""',
  '"a b" "c d"',
  'a"b"c',
  '-',
  '~',
  'title:',
  ':crash',
  'TITLE:Crash',
  'ti-tle:x',
  'unknown:x',
  "\xE6\x9D\xB1\xE4\xBA\xAC",
  '_private',
  'foo-bar',
  'foo.bar_baz',
  "it's",
  'title: crash',
  'title:  -crash',
  "a\tb\nc",
  "a\xC2\xA0b",
  str_repeat('a', 1024),
  str_repeat('a', 1025),
  str_repeat('ab ', 400),
);

$pieces = array(
  'a', 'b', 'crash', 'Crash', 'running', 'reports', 'D12', '1e3', '42',
  'title', 'body', 'core', 'comment', 'all', 'x-y',
  ' ', ' ', ' ', '  ', "\t", "\n",
  ':', ':', '-', '-', '~', '=', '+', '"', '"', '"', "'", '_', '.', ',',
  '(', ')', '#', '@', '/',
  "\xC3\xA9", "\xE6\x9D\xB1", "\xF0\x9F\x8E\x89", "\xC2\xA0",
  "\xE2\x80\xA8", "\xC3\x89",
);

for ($ii = 0; $ii < 2000; $ii++) {
  $query = '';
  $length = mt_rand(1, 12);
  for ($jj = 0; $jj < $length; $jj++) {
    $query .= $pieces[mt_rand(0, count($pieces) - 1)];
  }
  $queries[] = $query;
}

$engine = new DifferentialRevisionFerretEngine();
$ngram_engine = new PhabricatorSearchNgramEngine();

$results = array();
foreach ($queries as $query) {
  foreach (array(true, false) as $enable_functions) {
    $compiler = id(new PhutilSearchQueryCompiler())
      ->setEnableFunctions($enable_functions);

    $result = array(
      'query' => $query,
      'functions' => $enable_functions,
    );

    try {
      $tokens = $compiler->newTokens($query);
    } catch (PhutilSearchQueryCompilerSyntaxException $ex) {
      $result['error'] = $ex->getMessage();
      $results[] = $result;
      continue;
    }

    $list = array();
    foreach ($tokens as $token) {
      $value = $token->getValue();
      $item = array(
        'operator' => $token->getOperator(),
        'quoted' => $token->isQuoted(),
        'value' => $value,
        'function' => $token->getFunction(),
      );

      if ($enable_functions) {
        $function = $token->getFunction();
        if ($function === null) {
          $function = $engine->getDefaultFunctionKey();
        }
        try {
          $item['field'] = $engine->getFunctionForName($function)
            ->getFerretFieldKey();
        } catch (PhutilSearchQueryCompilerSyntaxException $ex) {
          $item['field_error'] = $ex->getMessage();
        }
      }

      if ($value !== null) {
        $terms = $engine->newTermsCorpus($value);
        $item['terms'] = $terms;
        $item['stem'] = $stemmer->stemToken($value);
        $item['stem_terms'] = $engine->newTermsCorpus($item['stem']);
        $item['term_ngrams'] = array_map(
          'strval',
          $ngram_engine->getTermNgramsFromString($terms));
        $item['stem_ngrams'] = array_map(
          'strval',
          $ngram_engine->getTermNgramsFromString(
            $stemmer->stemToken(trim($terms, ' '))));
        $item['substring_ngrams'] = array_map(
          'strval',
          $ngram_engine->getSubstringNgramsFromString($value));
      }

      $list[] = $item;
    }

    $result['tokens'] = $list;
    $results[] = $result;
  }
}

file_put_contents(
  $out.'/compiler.json',
  json_encode($results, JSON_UNESCAPED_UNICODE)."\n");
