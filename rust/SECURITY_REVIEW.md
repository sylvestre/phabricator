# Fabrique – revue de sécurité

2026-12-04 · Sylvestre Ledru

## Périmètre

La décision attendue : peut-on activer la connexion web en Rust (`PHAB_RUST_LOGIN=1`) et garder routées vers Rust les écritures qui le sont déjà ? Tant que la revue n'est pas faite, la connexion reste désactivée et passe par PHP (`rust/DEPLOY.md:66`).

Fabrique est le portage en Rust (axum) du Phabricator de Mozilla, branche `rust-port`, dossier `rust/`. Il tourne à côté de PHP, sur la même base MySQL. nginx envoie certaines requêtes à Rust ; quand Rust ne sait pas reproduire PHP exactement, il répond 421 et nginx rejoue la requête sur PHP.

À revoir, par ordre de priorité :

1. La connexion web (W7) : BMO OAuth, sessions, MFA TOTP, connexion par mot de passe des administrateurs. Non routée aujourd'hui.
2. La validation de session et le CSRF de chaque requête servie par Rust, déjà en service pour les utilisateurs qui ont choisi l'interface Rust.
3. Le contrôle d'accès (crate `phab-policy`) : politiques, politiques personnalisées `PHID-PLCY`, révisions sécurisées, fichiers.
4. Les écritures routées : formulaires web et méthodes Conduit, avec le mécanisme de repli 421.
5. Les requêtes HTTP sortantes (webhooks, Harbormaster, Review Helper, BMO) et les sous-processus (`git`, détection MIME).
6. Le rendu HTML (remarkup, pages au style Phabricator) et les en-têtes de sécurité.

Les références de fichiers sont relatives à la racine du dépôt, au commit `d82c1667e8`. Le code n'a jamais eu de modèle de menace ; les listes les plus proches sont dans `RUST_PORT_STATUS.md` (lignes 872-963 et 1156-1168) et le tableau des risques de `RUST_PORT_PLAN.md:229-240`.

## Architecture

Rust répond ou rend la main à PHP, qui rejoue la requête :

```
Client (navigateur, Conduit)
  │
  ▼
nginx ── cookie phab_ui=rust ? ── non, ou en-tête X-Phab-Skip-Rust ──┐
  │ oui                                                              │
  ▼                                                                  ▼
Rust (phab-server) ── 421, 502 ou 504 : nginx rejoue la requête ──▶ PHP
  │ répond, ou 421 avant d'écrire                                    │ sert ou rejoue
  ▼                                                                  ▼
  └────────────────────────── MySQL partagée ◀───────────────────────┘
```

Rust et PHP écrivent dans la même base. Le repli 421 est voulu ; le rejeu des 502/504 après une écriture déjà faite par Rust est le risque principal de ce schéma. Les routes servies par Rust sont listées dans `rust/nginx/rust-web.conf` (pages) et `rust/nginx/rust-routes.conf` (Conduit).

## Connexion web (W7)

La connexion Rust n'est active qu'avec `PHAB_RUST_LOGIN=1` (`rust/crates/phab-web/src/login/mod.rs`, vers la ligne 75) ; sinon chaque route de connexion répond 421 et PHP la sert. Aucune de ces routes n'est dans nginx aujourd'hui.

| Élément | Où | À vérifier |
| --- | --- | --- |
| Routes `/auth/start/`, `/login/`, `/auth/login/{pkey}/`, `/auth/validate/`, `/auth/finish/`, `/auth/link\|refresh/{id}/`, `/auth/register/{akey}/`, `/auth/confirmlink/{akey}/`, `/logout/` | `rust/crates/phab-web/src/router.rs:19-48`, `login/*.rs` | Que chaque refus arrive avant toute écriture |
| État OAuth BMO : `weak_digest(phcid, security.hmac-key)`, comparaison en temps constant | `rust/crates/phab-auth/src/oauth.rs:35-57` | Liaison de l'état au cookie `phcid`, rejeu du code |
| Rappel BMO : 421 avant d'utiliser le code (erreur, pas de `phcid`, mauvais état, pas de code) ; après l'échange, les erreurs sont rendues par Rust | `login/provider.rs:111-136` | Erreurs après l'échange du code |
| Client HTTP Bugzilla : sans redirection, délais 5 s et 30 s ; `bugzilla.require_mfa` | `oauth.rs:24-31`, `provider.rs:182` | — |
| Jeton d'accès BMO stocké dans les propriétés du compte externe | `provider.rs:170-178` | Stockage en clair, comme PHP |
| Session : jeton de 40 caractères (`rand::rng()`), `sessionKey` = HMAC-SHA256 avec la clé `session.digest` | `phab-auth/src/session.rs:322-373`, `phab-core/src/random.rs:9` | Source d'aléa, collisions |
| Session toujours partielle à la connexion, puis passage complet dans `/auth/finish/` ; `next` vérifié par `is_valid_local_uri` | `provider.rs:331-361`, `finish.rs:163-175`, `request.rs:364-378` | Redirection ouverte |
| MFA : TOTP seul, ±1 pas de 30 s, haute sécurité 15 min, limite `auth.factor` 10 par heure et par utilisateur | `mfa.rs`, `totp.rs`, `rate_limit.rs:29-33` | Rejeu d'un code TOTP dans sa fenêtre, ordre limite/écriture |
| Mot de passe : administrateurs seulement, limite `auth.password` 100 par heure et par IP, 421 si CAPTCHA | `provider.rs:488-529`, `rate_limit.rs:22` | IP prise au **dernier** saut de `X-Forwarded-For` (`request.rs:217-223`) : confiance du proxy en production |
| Déconnexion, `auth.logout` (Conduit, seulement avec la connexion active ; rien n'est écrit en mode shadow) | `login/logout.rs`, `apps/auth/src/lib.rs:20-58` | CSRF de la déconnexion |

Restent à PHP : invitations, facteurs autres que TOTP, inscriptions avec vérification d'adresse, `auth.email-domains`, CAPTCHA, mise à niveau des hachages de mot de passe, mots de passe des non-administrateurs, `conduit.connect` et `conduit.getcertificate`. Les listes fonction par fonction à relire sont dans `RUST_PORT_STATUS.md:872-939`.

## Contrôle d'accès

Le crate `rust/crates/phab-policy` est la frontière de sécurité : il se dit « fermé par défaut » quand un fait manque (`lib.rs:1-12`), et `rust/AGENTS.md:667` demande une revue dédiée. C'est déjà en service pour tous les utilisateurs de l'interface Rust.

**Session de chaque requête** (connexion Rust désactivée ou non) : `WebUser::from_headers` (`rust/crates/phab-web/src/viewer.rs:185-270`) et `load_user_for_session` (`phab-auth/src/session.rs:139-226`).

- Sans `phsid`, ou avec un jeton sans préfixe `U/` : 421, PHP sert la page.
- La ligne est cherchée par la clé HMAC-SHA256 **ou** l'ancien condensé faible, qui est alors mis à niveau sur place (L207-218).
- `sessionExpires` n'est pas filtré dans la requête, comme dans PHP (`PhabricatorAuthSessionEngine.php`, vers la ligne 150) : à confirmer que l'expiration est bien appliquée ailleurs.
- La session est prolongée (écriture en base) à chaque requête, sauf en lecture seule.
- Utilisateur désactivé : 403 ; session partielle : 421 ; MFA obligatoire sans facteur : 403 ; adresse non vérifiée : 421 ; non approuvé : 403. Un refus de politique devient 421 (`error.rs`, `PolicyDenied`).

**Politiques**

- `filter.rs` porte `PhabricatorPolicyFilter` (profondeur des politiques étendues limitée à 32) ; `rules.rs` connaît 8 classes de règles et refuse les autres ; `loader.rs` charge les faits et les politiques `PHID-PLCY`.
- Espaces : `facts.Space`, et le blocage « pas d'espace » dans `viewer.rs:83-92`.
- Appelants à vérifier : `apps/differential/src/storage.rs:337-410` (`visible_revisions`), cartes de survol (`phab-web/src/hovercard.rs:448,541`), handles (`apps/phid/src/handles.rs`), autocomplétion (`typeahead.rs:50`), projets (`apps/project/src/policy.rs`).
- Nouveau depuis le 4 décembre : le dialogue des politiques personnalisées (`policy_edit.rs`) et le changement de politique d'une révision (`edit/policies.rs`), qui vérifie que l'acteur garde l'accès après le changement.

**Révisions sécurisées (Mozilla)**

- Le projet `secure-revision` et `differential.custom.revision.visibility` sont lus en omnipotent dans `apps/differential/src/visibility.rs`.
- La vérification du groupe « mozilla-phabricator-emails » (`apps/feed/src/email/mod.rs`, vers les lignes 100-115) est sautée quand `bugzilla.url` vaut l'URL de développement : à vérifier en production.

**Fichiers** (`rust/crates/phab-web/src/files/data.rs`)

- La clé secrète de l'URI est le seul contrôle ; le fichier est chargé en omnipotent, comme PHP.
- La clé est comparée avec un simple `!=` (L190), pas en temps constant.
- Sur le domaine principal, la redirection vers `security.alternate-file-domain` est laissée à PHP.

## Écritures, requêtes sortantes et rendu

Le point le plus risqué est le rejeu : nginx renvoie à PHP les réponses 421, mais aussi 502 et 504, y compris sur les routes qui écrivent. Une écriture Rust interrompue par un délai dépassé peut donc être rejouée par PHP et appliquée deux fois.

**Repli 421 et rejeu**

- `rust/nginx/page.inc:16-17` : `error_page 418 421 502 504 = @php` pour toutes les pages, y compris `/D<id>/action`, `/file/upload/`, les réglages, `/people/disable/`. Son commentaire dit encore « Pages are read-only ».
- La règle « 421 avant toute écriture » n'est garantie que par convention dans le code (`Outcome::Unsupported`, `PageError::Fallback`, séparation `plan`/`execute`), sans contrôle mécanique.
- Conduit (`rust/nginx/rust-routes.conf:20-36`) ne rejoue que 418 et 421, pas 502/504. En mode shadow, PHP répond et Rust ne fait que comparer, sans écrire (`Writes::Skipped`, `phab-conduit/src/edit.rs:138`).
- Un client peut forcer PHP avec l'en-tête `X-Phab-Skip-Rust` (`page.inc:13`) : sans danger en soi, mais à savoir.

**CSRF** (`rust/crates/phab-auth/src/csrf.rs`)

- Port de `PhabricatorAuthCSRFEngine` : `B@` + sel de 8 caractères + 16 caractères hexadécimaux d'un HMAC-SHA256, fenêtre de −6 à +1 heure, comparaison en temps constant.
- Vérifié par `WebUser::is_valid_csrf_token` (`viewer.rs:151`) et `web_edit::check_form_post` (`web_edit.rs:548-563`), et dans chaque module d'écriture (liste à reprendre par `grep is_valid_csrf_token`).
- Jeton invalide : en général 421, PHP rejoue et affiche sa propre erreur. Exceptions : `/D<id>/action` (`actions.rs:520`) et `/rust-ui/preview` (`preview.rs:37`) répondent 400.
- Les cookies `phab_ui` et `phab_style` sont posés par un GET sans CSRF (`opt_in.rs:61-66`, `style.rs`), avec `SameSite=Lax; HttpOnly`. Le paramètre `next=` refuse `//`, `/\` et les caractères de contrôle (`opt_in.rs:19-31`).
- Les cookies de connexion posés par Rust n'ont pas de `SameSite`, comme ceux de PHP (`request.rs:256-297`).

**Conduit**

- Jetons d'API comparés en clair (`token IN (?)`, `phab-auth/src/token.rs:40-160`), comme PHP. Un jeton `cli-` devient permanent à la première utilisation.
- Conduit par cookie de session, certificats, `sessionKey` : 421, PHP sert.
- Environ 38 méthodes d'écriture sont routées vers Rust (`rust-routes.conf:29-36`), dont `differential.revision.edit`, `file.upload`, `user.enable/disable`, `policy.create`, `diffusion.repository.edit`, `harbormaster.*`.
- `Access-Control-Allow-Origin: *` sur les réponses, comme PHP (`PhabricatorConduitAPIController.php:150`).

**Requêtes HTTP sortantes**

- `safe_remote_uri` (`rust/crates/apps/harbormaster/src/engine/http.rs:240-355`) protège les étapes HTTP de Harbormaster, les webhooks et Review Helper. Il ne vérifie que les adresses **IPv4** ; il fixe l'IP résolue pour http mais **pas pour https** (rebinding DNS).
- Les clients du worker (`bins/phab-worker/src/http.rs`) et du web (`phab-web/src/state.rs:40-46`) suivent les redirections **sans revérifier** la cible, pour imiter cURL dans PHP : risque de SSRF par redirection.
- Les remotes de dépôts ne sont pas filtrés (comme PHP) ; `file://` est accepté.

**Sous-processus et secrets**

- `unsafe_code = "forbid"` dans tout le workspace (`rust/Cargo.toml:79`).
- `git` local : environnement vidé, chemin pris dans la colonne `localPath` ; `git` distant : environnement transmis (`apps/diffusion/src/git.rs:96-115,257`). Les refs commençant par `-` sont refusées et `--` est utilisé.
- `PHAB_MIME_COMMAND` est découpé sur les espaces et lancé sur un fichier temporaire (`apps/files/src/mime.rs:30-75`).
- Une valeur par défaut de `security.hmac-key` est codée en dur (`phab-core/src/config.rs:77`) : à vérifier qu'elle ne peut pas servir en production. MySQL sans options TLS (`phab-db/src/database.rs:53-78`).

**Rendu HTML**

- Remarkup (`rust/crates/phab-remarkup`) : `markup::tag` échappe les attributs et **panique** sur un lien `javascript:` (`markup.rs:131-181`) ; à vérifier que la panique ne fait pas tomber le service.
- Pages au style Phabricator : `phui::phutil_tag` (`phab-web/src/phui/mod.rs:130-152`) échappe les attributs mais n'a **pas** de contrôle `javascript:` ; le contenu est du HTML déjà échappé par l'appelant.
- Templates askama : 123 filtres `|safe` dans 56 fichiers, à passer en revue.
- Pages modernes : CSP `default-src 'self'`, `frame-ancestors 'none'`, `X-Frame-Options: Deny`, `nosniff` (`response.rs:11-33`). Pages au style Phabricator : origine de la CSP non tracée ; les en-têtes de `nginx/site.conf:41-53` ne s'appliquent pas aux réponses de Rust.

## Comment tester

Le stack de développement fait tourner PHP et Rust côte à côte ; `rust/README.md`, `rust/TESTING.md` et `rust/DEPLOY.md` décrivent l'installation.

1. Démarrer le stack : `docker compose -f docker-compose.yml -f rust/docker-compose.rust.yml up -d --build`. Le service Rust monte `/app` et `/var/repo` en lecture seule.
2. Passer sur l'interface Rust : `GET /rust-ui/on` pose le cookie `phab_ui=rust` ; `/rust-ui/style/modern` ou `/rust-ui/style/phabricator` choisit le style.
3. Activer la connexion Rust pour la tester : `PHAB_RUST_LOGIN=1` dans l'environnement du service `phab-rust`, puis ajouter les routes `/auth/*` dans `rust/nginx/rust-web.conf` (elles n'y sont pas).
4. Tests du workspace, avec une MySQL jetable : `PHAB_TEST_MYSQL_URL=mysql://root:password@127.0.0.1:<port> PHAB_TEST_REQUIRE_MYSQL=1 cargo test --workspace` dans `rust/`. Sans `PHAB_TEST_MYSQL_URL`, les tests MySQL sont sautés.
5. Routage nginx : `sh rust/scripts/test-nginx-routing.sh` (ses propres conteneurs, 318 vérifications).
6. Comparaison avec PHP : `rust/scripts/write-parity.py` (Conduit), `web-write-parity.py` (formulaires), `worker-parity.py` (tâches), `page-compare.py` (pages). Ces scripts écrivent dans la base du stack.

Tests de sécurité existants :

- Connexion : `rust/crates/phab-web/tests/login.rs` (état OAuth refusé avant l'appel à Bugzilla, sessions partielles, redirection ouverte, TOTP, mot de passe administrateur, CSRF de la déconnexion, inscription, liaison ; `every_login_route_goes_to_php_when_rust_login_is_off`, L403), `phab-auth/tests/{login,auth}.rs`, `phab-web/tests/settings_actions.rs` (actions en haute sécurité).
- Politiques : `phab-policy/tests/{filter,loader}.rs`, `apps/differential/tests/visibility.rs`.
- Cookies et redirections : tests unitaires de `opt_in.rs`, `style.rs`, `request.rs`.
- Scénarios comparés à PHP : `rust/parity/visibility.json`, `parity/web-writes/fallbacks.json`, `parity/web-writes/people-admin.json`.

La comparaison avec PHP montre que Rust fait la même chose que PHP, pas que ce que fait PHP est sûr : un défaut de PHP reproduit fidèlement passe ces tests.

## Questions ouvertes

- [ ] Le rejeu des 502/504 sur les routes qui écrivent est-il acceptable, ou faut-il ne rejouer que 418/421 sur ces routes ?
- [ ] Faut-il un contrôle mécanique de « 421 avant toute écriture » plutôt qu'une convention ?
- [ ] Quel saut de `X-Forwarded-For` croire en production (limites de débit, journaux) ?
- [ ] Les requêtes sortantes doivent-elles revérifier chaque redirection, couvrir IPv6 et fixer l'IP en https, quitte à diverger de PHP ?
- [ ] La valeur par défaut de `security.hmac-key` peut-elle servir en production si la configuration est incomplète ?
- [ ] La clé secrète des fichiers doit-elle être comparée en temps constant ?
- [ ] La panique du remarkup sur `javascript:` est-elle rattrapée sans faire tomber le service ?
- [ ] Quelle CSP s'applique aux pages au style Phabricator servies par Rust ?
- [ ] Les 123 `|safe` des templates sont-ils tous sur du contenu déjà échappé ?
- [ ] Quand Rust reproduit un comportement discutable de PHP (jetons d'API en clair, `Access-Control-Allow-Origin: *`, cookies sans `SameSite`), corrige-t-on dans les deux, ou on garde la parité ?
- [ ] La vérification du groupe d'e-mails Mozilla, sautée quand `bugzilla.url` vaut l'URL de développement, est-elle bien active en production ?
