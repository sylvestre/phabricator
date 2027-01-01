<?php

// Writes the catalogs the Rust pages and phab-cli read instead of PHP's
// classes: the applications, the configuration options and the Conduit
// methods, as JSON on stdout. Run it in the PHP container of the dev stack
// and keep its output in the crates (rust/README.md, "Catalogs"):
//
//   docker compose exec -T phabricator php /dev/stdin applications \
//     < rust/scripts/generate-catalogs.php \
//     > rust/crates/phab-web/catalog/applications.json
//
// with "applications", "config", "conduit", "storage", "herald",
// "editengine" or "conduitdocs" as the argument.

$which = isset($argv[1]) ? $argv[1] : null;
$root = '/app/phabricator';
require_once $root.'/scripts/init/init-script.php';

function catalog_private($object, $name) {
  $class = new ReflectionClass($object);
  while (!$class->hasProperty($name)) {
    $class = $class->getParentClass();
  }
  $property = $class->getProperty($name);
  $property->setAccessible(true);
  return $property->getValue($object);
}

function catalog_string($value) {
  if ($value === null) {
    return null;
  }
  if ($value instanceof PhutilSafeHTML) {
    return $value->getHTMLContent();
  }
  return (string)$value;
}

function catalog_applications() {
  $user = new PhabricatorUser();
  $admin = id(new PhabricatorUser())->setIsAdmin(true);
  $out = array();
  $applications = PhabricatorApplication::getAllApplications();
  foreach ($applications as $application) {
    $capabilities = array();
    $method = new ReflectionMethod($application, 'getCustomCapabilities');
    $method->setAccessible(true);
    $specs = $method->invoke($application);
    foreach ($specs as $capability => $spec) {
      $capabilities[] = array(
        'key' => $capability,
        'label' => $application->getCapabilityLabel($capability),
        'default' => idx($spec, 'default', PhabricatorPolicies::POLICY_USER),
        'editable' => (bool)idx($spec, 'edit', true),
        'caption' => catalog_string(idx($spec, 'caption')),
      );
    }
    $articles = array();
    foreach ($application->getHelpDocumentationArticles($user) as $article) {
      $articles[] = array(
        'name' => catalog_string($article['name']),
        'href' => (string)$article['href'],
      );
    }
    $out[] = array(
      'class' => get_class($application),
      'name' => catalog_string($application->getName()),
      'short_description' => catalog_string(
        $application->getShortDescription()),
      'flavor_text' => catalog_string($application->getFlavorText()),
      'overview' => catalog_string($application->getOverview()),
      'icon' => $application->getIcon(),
      'base_uri' => $application->getBaseURI(),
      'group' => $application->getApplicationGroup(),
      'order' => (float)$application->getApplicationOrder(),
      'launchable' => (bool)$application->isLaunchable(),
      'unlisted' => (bool)$application->isUnlisted(),
      'prototype' => (bool)$application->isPrototype(),
      'can_uninstall' => (bool)$application->canUninstall(),
      'first_party' => (bool)$application->isFirstParty(),
      'pinned_by_default' => (bool)$application->isPinnedByDefault($user),
      'pinned_by_default_for_admins' =>
        (bool)$application->isPinnedByDefault($admin),
      'capabilities' => $capabilities,
      'help_articles' => $articles,
    );
  }
  return $out;
}

function catalog_config() {
  $out = array();
  $options = PhabricatorApplicationConfigOptions::loadAllOptions();
  ksort($options);
  foreach ($options as $key => $option) {
    $type = $option->getType();
    $enum = null;
    if ($type == 'enum') {
      $enum = array_map('catalog_string', $option->getEnumOptions());
    }
    $classes = null;
    if ($type == 'class') {
      $symbols = id(new PhutilSymbolLoader())
        ->setType('class')
        ->setAncestorClass($option->getBaseClass())
        ->setConcreteOnly(true)
        ->selectSymbolsWithoutLoading();
      $classes = array_values(ipull($symbols, 'name'));
      sort($classes);
    }
    $examples = array();
    foreach ((array)$option->getExamples() as $example) {
      $examples[] = array(
        'value' => is_array($example[0]) ? $example[0] : catalog_string($example[0]),
        'description' => catalog_string($example[1]),
      );
    }
    $group = $option->getGroup();
    $out[] = array(
      'key' => $key,
      'type' => $type,
      'default' => $option->getDefault(),
      'summary' => catalog_string($option->getSummary()),
      'description' => catalog_string($option->getDescription()),
      'locked' => (bool)catalog_private($option, 'locked'),
      'hidden' => (bool)catalog_private($option, 'hidden'),
      'locked_message' => catalog_string(
        catalog_private($option, 'lockedMessage')),
      'group' => $group ? $group->getName() : null,
      'group_key' => $group ? $group->getKey() : null,
      'bool_options' => $type == 'bool'
        ? array_map('catalog_string', $option->getBoolOptions())
        : null,
      'enum_options' => $enum,
      'classes' => $classes,
      'base_class' => $option->getBaseClass(),
      'examples' => $examples,
    );
  }
  return $out;
}

function catalog_conduit() {
  $out = array();
  $user = new PhabricatorUser();
  $methods = id(new PhutilClassMapQuery())
    ->setAncestorClass('ConduitAPIMethod')
    ->setSortMethod('getSortOrder')
    ->execute();
  foreach ($methods as $method) {
    $method->setViewer($user);
    $application = $method->getApplication();
    $errors = array();
    foreach ($method->getErrorTypes() as $code => $meaning) {
      $errors[] = array('code' => $code, 'meaning' => catalog_string($meaning));
    }
    $params = array();
    foreach ($method->getParamTypes() as $name => $type) {
      $params[] = array('name' => $name, 'type' => catalog_string($type));
    }
    try {
      $pages = count($method->getDocumentationPages($user));
    } catch (Exception $ex) {
      $pages = -1;
    }
    $out[] = array(
      'name' => $method->getAPIMethodName(),
      'application_name' => $method->getApplicationName(),
      'application' => $application ? get_class($application) : null,
      'summary' => catalog_string($method->getMethodSummary()),
      'description' => catalog_string($method->getMethodDescription()),
      'status' => $method->getMethodStatus(),
      'status_description' => catalog_string(
        $method->getMethodStatusDescription()),
      'return_type' => catalog_string($method->getReturnType()),
      'params' => $params,
      'errors' => $errors,
      'scope' => $method->getRequiredScope(),
      'internal' => (bool)$method->isInternalAPI(),
      'requires_authentication' => (bool)$method->shouldRequireAuthentication(),
      'documentation_pages' => $pages,
    );
  }
  return $out;
}

function catalog_storage() {
  $root = dirname(phutil_get_library_root('phabricator'));
  $out = array();
  foreach (PhabricatorSQLPatchList::buildAllPatches() as $patch) {
    $name = $patch->getName();
    if (!strncmp($name, $root.'/', strlen($root) + 1)) {
      $name = '{root}'.substr($name, strlen($root));
    }
    $out[] = array(
      'key' => $patch->getFullKey(),
      'phase' => $patch->getPhase(),
      'type' => $patch->getType(),
      'name' => $name,
    );
  }
  return $out;
}

// What HeraldRuleController::setupEditorBehavior() gives the rule editor's
// script for a new rule of each adapter and rule type (object rules too:
// what it offers them depends on neither the rule's object nor the viewer):
// the "info" (fields, conditions, actions and their values), the default
// row, the repetition options and the names. None of it depends on the
// viewer or the rule; the rules a rule may depend on, the rule's own
// conditions and actions and the tokenizer template are the page's.
function catalog_herald() {
  $viewer = new PhabricatorUser();
  $controller = new HeraldRuleController();
  $call = function ($name, array $args) use ($controller) {
    $method = new ReflectionMethod($controller, $name);
    $method->setAccessible(true);
    return $method->invokeArgs($controller, $args);
  };
  $rule_types = HeraldRuleTypeConfig::getRuleTypeMap();
  $out = array();
  $adapters = HeraldAdapter::getAllAdapters();
  $adapters = msort($adapters, 'getAdapterContentType');
  foreach ($adapters as $adapter) {
    $content_type = $adapter->getAdapterContentType();
    $types = array();
    foreach ($rule_types as $rule_type => $rule_type_name) {
      if (!$adapter->supportsRuleType($rule_type)) {
        continue;
      }
      // As the controller has it: a new adapter for each rule.
      $adapter = HeraldAdapter::getAdapterForContentType($content_type);
      $all_fields = $adapter->getFieldNameMap();
      $all_conditions = $adapter->getConditionNameMap();
      $all_actions = $adapter->getActionNameMap($rule_type);
      $field_map = array_select_keys($all_fields, $adapter->getFields());
      $action_map = array_select_keys(
        $all_actions,
        $adapter->getActions($rule_type));

      $info = array();
      $info['fields'] = $call('getFieldGroups', array($adapter, $field_map));
      $info['conditions'] = $all_conditions;
      $info['actions'] = $call('getActionGroups', array($adapter, $action_map));
      $info['valueMap'] = array();
      foreach ($field_map as $field => $name) {
        try {
          $field_conditions = $adapter->getConditionsForField($field);
        } catch (Exception $ex) {
          $field_conditions = array(HeraldAdapter::CONDITION_UNCONDITIONALLY);
        }
        $info['conditionMap'][$field] = $field_conditions;
      }
      foreach ($field_map as $field => $fname) {
        foreach ($info['conditionMap'][$field] as $condition) {
          $value_key = $adapter->getValueTypeForFieldAndCondition(
            $field,
            $condition);
          if ($value_key instanceof HeraldFieldValue) {
            $value_key->setViewer($viewer);
            $spec = $value_key->getControlSpecificationDictionary();
            $value_key = $value_key->getFieldValueKey();
            $info['valueMap'][$value_key] = $spec;
          }
          $info['values'][$field][$condition] = $value_key;
        }
      }
      $info['rule_type'] = $rule_type;
      foreach ($action_map as $action => $name) {
        try {
          $value_key = $adapter->getValueTypeForAction($action, $rule_type);
        } catch (Exception $ex) {
          $value_key = new HeraldEmptyFieldValue();
        }
        if ($value_key instanceof HeraldFieldValue) {
          $value_key->setViewer($viewer);
          $spec = $value_key->getControlSpecificationDictionary();
          $value_key = $value_key->getFieldValueKey();
          $info['valueMap'][$value_key] = $spec;
        }
        $info['targets'][$action] = $value_key;
      }

      $default_group = head($info['fields']);
      $default_field = head_key($default_group['options']);
      $default_actions = head($info['actions']);
      $types[$rule_type] = array(
        'default' => array(
          'field' => $default_field,
          'condition' => head($info['conditionMap'][$default_field]),
          'action' => head_key($default_actions['options']),
        ),
        'info' => $info,
      );
    }
    $repetition = array_select_keys(
      HeraldRule::getRepetitionPolicySelectOptionMap(),
      $adapter->getRepetitionOptions());
    $out[$content_type] = array(
      'name' => catalog_string($adapter->getAdapterContentName()),
      'repetition' => array_map('catalog_string', $repetition),
      'rule_types' => $types,
    );
  }
  return $out;
}

// The fields of the configurable edit engines the Rust pages serve, as
// `getFieldsForConfig()` builds them for a form without locks, order,
// defaults or preamble, and the configuration they depend on (the Rust
// pages leave the forms to PHP when it differs).
function catalog_editengine() {
  $viewer = head(id(new PhabricatorPeopleQuery())
    ->setViewer(PhabricatorUser::getOmnipotentUser())
    ->withIsAdmin(true)
    ->needUserSettings(true)
    ->execute());
  $keys = array(
    'differential.fields',
    'merge.conflict.enabled',
    'projects.fields',
    'projects.custom-field-definitions',
    'projects.subtypes',
  );
  $config = array();
  foreach ($keys as $key) {
    $config[$key] = PhabricatorEnv::getEnvConfig($key);
  }
  $engines = array();
  $engine_keys = array(
    'differential.revision',
    'transactions.editengine.config',
    'files.file',
    'projects.project',
    'calendar.event',
  );
  foreach ($engine_keys as $engine_key) {
    $engine = PhabricatorEditEngine::getByKey($viewer, $engine_key)
      ->setViewer($viewer);
    $form = PhabricatorEditEngineConfiguration::initializeNewConfiguration(
      $viewer,
      $engine);
    $fields = array();
    foreach ($engine->getFieldsForConfig($form) as $field) {
      $fields[] = array(
        'key' => $field->getKey(),
        'label' => catalog_string($field->getLabel()),
        'form' => (bool)$field->getIsFormField(),
        'reorderable' => (bool)$field->getIsReorderable(),
        'lockable' => (bool)$field->getIsLockable(),
        'hidden' => (bool)$field->getIsHidden(),
        'locked' => (bool)$field->getIsLocked(),
        'defaultable' => (bool)$field->getIsDefaultable(),
        'class' => get_class($field),
      );
    }
    $engines[$engine_key] = $fields;
  }
  return array(
    'config' => $config,
    'engines' => $engines,
  );
}

// The documentation pages of `$method` for `$viewer`, rendered, or `false`
// when PHP fails for this viewer (Rust leaves the page to PHP).
function catalog_conduitdocs_pages($method, $viewer) {
  $method->setViewer($viewer);
  try {
    $pages = $method->getDocumentationPages($viewer);
  } catch (Exception $ex) {
    return false;
  }
  $rendered = array();
  foreach ($pages as $page) {
    // A new response for each page, to see what it requires.
    $property = new ReflectionProperty('CelerityAPI', 'response');
    $property->setAccessible(true);
    $property->setValue(null, new CelerityStaticResourceResponse());
    $response = CelerityAPI::getStaticResourceResponse();
    $html = hsprintf('%s', $page->newView())->getHTMLContent();
    $resources = array();
    foreach (catalog_private($response, 'symbols') as $source => $names) {
      foreach ($names as $name => $ignored) {
        $resources[] = $name;
      }
    }
    $rendered[] = array(
      'name' => catalog_string($page->getName()),
      'anchor' => $page->getAnchor(),
      'icon' => $page->getIconIcon(),
      'html' => $html,
      'resources' => $resources,
      'metadata' => array_values(catalog_private($response, 'metadata')),
      'behaviors' => array_keys(catalog_private($response, 'behaviors')),
    );
  }
  return $rendered;
}

// The documentation pages of the Conduit console
// (`getDocumentationPages()`: the search and edit engines' methods), as PHP
// renders them for a logged-in user who saved no query, for an
// administrator and for a logged-out visitor (each `null` when it is the
// user's): each page's name, anchor, icon, HTML and the resources
// it requires, in order. The pages depend on the install (custom fields,
// Spaces): `config` and `spaces` say what they were generated with, and
// the Rust console leaves the pages to PHP when the install differs;
// `anonymous_config`, the configuration the visitor's pages were rendered
// with, which Rust checks too.
function catalog_conduitdocs() {
  // Every option of custom fields and subtypes, and the applications.
  $keys = array('phabricator.uninstalled-applications');
  foreach (PhabricatorApplicationConfigOptions::loadAllOptions() as $key => $o) {
    if (preg_match('/\\.(fields|custom-field-definitions|subtypes)\z/', $key)) {
      $keys[] = $key;
    }
  }
  sort($keys);
  $config = array();
  foreach ($keys as $key) {
    $config[$key] = PhabricatorEnv::getEnvConfig($key);
  }
  $spaces = (bool)PhabricatorSpacesNamespaceQuery::getSpacesExist();
  // Users with the default settings (no favorite policies).
  $settings = array(PhabricatorUserPreferencesCacheType::KEY_PREFERENCES => '[]');
  $viewers = array(
    'user' => id(new PhabricatorUser())
      ->setPHID('PHID-USER-conduitdocs')
      ->attachRawCacheData($settings),
    'admin' => id(new PhabricatorUser())
      ->setPHID('PHID-USER-conduitdocs')
      ->setIsAdmin(true)
      ->attachRawCacheData($settings),
    'anonymous' => id(new PhabricatorUser())
      ->attachRawCacheData($settings),
  );
  // Logged-out visitors exist only on public installs: their pages are
  // rendered as `policy.allow-public` lets them see them (on a private
  // install every page fails for them), and the catalog records it.
  $anonymous_config = array('policy.allow-public' => true);
  $methods = id(new PhutilClassMapQuery())
    ->setAncestorClass('ConduitAPIMethod')
    ->setSortMethod('getSortOrder')
    ->execute();
  $out = array();
  foreach ($methods as $method) {
    $variants = array();
    foreach ($viewers as $kind => $viewer) {
      // The visitor's pages, under `$anonymous_config`.
      $env = null;
      if ($kind == 'anonymous') {
        $env = PhabricatorEnv::beginScopedEnv();
        foreach ($anonymous_config as $key => $value) {
          $env->overrideEnvConfig($key, $value);
        }
      }
      try {
        $variants[$kind] = catalog_conduitdocs_pages($method, $viewer);
      } finally {
        // The scoped configuration ends here, whatever happened.
        unset($env);
      }
    }
    if (!$variants['user']) {
      continue;
    }
    $engine_class = null;
    if ($method instanceof PhabricatorSearchEngineAPIMethod) {
      $engine_class = get_class($method->newSearchEngine());
    }
    $out[] = array(
      'name' => $method->getAPIMethodName(),
      'search_engine' => $engine_class,
      'user' => $variants['user'],
      'admin' => ($variants['admin'] == $variants['user'])
        ? null
        : $variants['admin'],
      'anonymous' => ($variants['anonymous'] == $variants['user'])
        ? null
        : $variants['anonymous'],
    );
  }
  return array(
    'config' => $config,
    'spaces' => $spaces,
    'anonymous_config' => $anonymous_config,
    'methods' => $out,
  );
}

switch ($which) {
  case 'applications':
    $data = catalog_applications();
    break;
  case 'config':
    $data = catalog_config();
    break;
  case 'conduit':
    $data = catalog_conduit();
    break;
  case 'conduitdocs':
    echo id(new PhutilJSON())->encodeFormatted(catalog_conduitdocs());
    exit(0);
  case 'storage':
    $data = catalog_storage();
    break;
  case 'herald':
    echo id(new PhutilJSON())->encodeFormatted(catalog_herald());
    exit(0);
  case 'editengine':
    echo id(new PhutilJSON())->encodeFormatted(catalog_editengine());
    exit(0);
  default:
    fwrite(STDERR, "usage: generate-catalogs.php applications|config|conduit|storage|herald|editengine|conduitdocs\n");
    exit(1);
}
echo id(new PhutilJSON())->encodeAsList($data);
