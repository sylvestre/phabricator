<?php

// Highlights the cases of ../data/syntax_input.json (stdin) with PHP's
// engine, PhabricatorSyntaxHighlighter::newEngine() with the default
// syntax.filemap and pygments.enabled on or off, for tests/syntax.rs.
// It needs the Phabricator libraries and the image's Pygments, so run it
// in the PHP container:
//
//   (cd ../data && python3 syntax_input.py)
//   docker cp syntax.php phabricator-phabricator-1:/tmp/syntax.php
//   docker exec -i phabricator-phabricator-1 php /tmp/syntax.php \
//     < ../data/syntax_input.json > ../data/syntax_expected.json

require_once '/app/phabricator/scripts/init/init-script.php';

$filemap = array(
  '@\.arcconfig$@' => 'json',
  '@\.arclint$@' => 'json',
  '@\.divinerconfig$@' => 'json',
);

$cases = phutil_json_decode(file_get_contents('php://stdin'));
$output = array();
foreach ($cases as $case) {
  $engine = id(new PhutilDefaultSyntaxHighlighterEngine())
    ->setConfig('pygments.enabled', $case['pygments'])
    ->setConfig('filename.map', $filemap);

  $source = base64_decode($case['source']);
  $language = $case['language'];
  if ($case['filename'] !== null) {
    $language = $engine->getLanguageFromFilename($case['filename']);
  }

  $html = $engine->highlightSource($language, $source);

  $output[] = array(
    'name' => $case['name'],
    'language' => $language,
    'safe' => ($html instanceof PhutilSafeHTML),
    'html' => base64_encode((string)$html),
  );
}

echo json_encode($output, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES)."\n";
