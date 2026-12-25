<?php

// Writes the catalog of typeahead datasources the help page of typeahead
// functions (`/typeahead/help/<class>/`) reads instead of PHP's classes:
// each datasource's application, its own functions
// (`getDatasourceFunctions()`, in PHP's order) and, for composite
// datasources, its components (`getComponentDatasources()`), as JSON on
// stdout. Run it in the PHP container of the dev stack (or of a parity
// copy) and keep its output in the crate:
//
//   docker exec -i <php container> php /dev/stdin \
//     < rust/scripts/generate-typeahead-catalog.php \
//     > rust/crates/phab-web/catalog/typeahead.json
//
// Datasources whose application PHP can't name without parameters (custom
// field proxies: PHP answers 404) and whose functions have no description
// (the test datasource: PHP warns) are left out; Rust sends them to PHP.

$root = '/app/phabricator';
require_once $root.'/scripts/init/init-script.php';

$viewer = PhabricatorUser::getOmnipotentUser();
$sources = id(new PhutilClassMapQuery())
  ->setAncestorClass('PhabricatorTypeaheadDatasource')
  ->execute();
ksort($sources);

$out = array();
foreach ($sources as $class => $source) {
  $source = id(clone $source)->setViewer($viewer);
  try {
    $application = $source->getDatasourceApplicationClass();
  } catch (Exception $ex) {
    continue;
  }

  $functions = array();
  $complete = true;
  foreach ($source->getDatasourceFunctions() as $key => $spec) {
    if (!isset($spec['description'])) {
      $complete = false;
      break;
    }
    $functions[] = array(
      'key' => (string)$key,
      'name' => idx($spec, 'name'),
      'arguments' => idx($spec, 'arguments'),
      'summary' => idx($spec, 'summary'),
      'description' => (string)$spec['description'],
    );
  }
  if (!$complete) {
    continue;
  }

  $components = null;
  if ($source instanceof PhabricatorTypeaheadCompositeDatasource) {
    $components = array();
    foreach ($source->getComponentDatasources() as $component) {
      $components[] = get_class($component);
    }
  }

  $out[] = array(
    'class' => $class,
    'application' => $application,
    'functions' => $functions,
    'components' => $components,
  );
}

echo json_encode($out, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES);
echo "\n";
