# Fabrique – revue de sécurité

2026-12-04, mis à jour le 2026-12-06 · Sylvestre Ledru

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

Les références de fichiers sont relatives à la racine du dépôt, au commit `d82c1667e8` pour les sections d'origine et `806261ed2a` pour « Changements depuis le 4 décembre ». Toutes les décisions de sécurité de ce document reviennent à l'équipe de revue : le mainteneur du portage ne les tranche pas. Le code n'a jamais eu de modèle de menace ; les listes les plus proches sont dans `RUST_PORT_STATUS.md` (lignes 872-963 et 1156-1168) et le tableau des risques de `RUST_PORT_PLAN.md:229-240`.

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

## Changements depuis le 4 décembre

Entre `d82c1667e8` et `806261ed2a` (171 commits), Rust sert beaucoup plus de pages dans le style par défaut et de nouvelles écritures. Ce qui touche à la sécurité :

**Contrôle d'accès**

- **Pages d'erreur dessinées par Rust** (`rust/crates/phab-web/src/error_pages.rs`) : la page 404, la page 403 des pages d'administration et la page « You Shall Not Pass » d'une exception de politique, qui explique les règles de la politique de l'objet. Avant, ces cas passaient à PHP (421). À vérifier : que l'explication ne révèle rien de plus que celle de PHP (noms de projets ou d'utilisateurs d'une politique personnalisée, objets d'un espace). Les cas que Rust ne sait pas expliquer exactement (politiques personnalisées dont PHP liste les règles, projets invisibles nommés dans une politique, révisions cachées par leur seul dépôt, installations avec Spaces) restent chez PHP.
- **Style moderne** : un POST de formulaire sur un objet que le lecteur ne peut ni voir ni modifier reçoit désormais la page 403 de Rust au lieu d'être rejoué par PHP. Le refus arrive avant toute écriture.
- **Fichiers visibles par l'objet auquel ils sont attachés** (`rust/crates/apps/files/src/search.rs`, `OtherObjects`) : un fichier attaché à une révision, un dépôt ou un journal de build (`HMCL`) est visible de qui voit cet objet, comme dans PHP. Un fichier attaché à un journal que le lecteur ne voit pas s'affiche sans ce journal dans la liste.
- **Politiques personnalisées** (dialogue `/policy/edit/…`, `policy_edit.rs`) et **changement de la politique d'une révision** (`edit/policies.rs`, aussi par `differential.revision.edit` et `differential.createrawdiff`) : Rust vérifie que l'acteur garde l'accès après le changement, et laisse à PHP les changements combinés avec des abonnés ou des relecteurs.
- **Refus de PHP reproduits par Rust** (`rust/crates/apps/differential/src/edit/refusals.rs`) : actions sur sa propre révision ou une révision fermée, créations incomplètes, diffs invisibles (texte de l'exception de politique de PHP), `user.edit` sans « Can Disable Users ». Les tests vérifient qu'aucune ligne ne change avant le refus.
- **Administrateurs** : Rust sert maintenant leurs pages. Le nombre de problèmes de configuration du menu est lu dans `phabricator_cache.cache_general` (`phabricator.setup.issue-keys`, `phui/page.rs`), que PHP écrit. Il peut être faux juste après un redémarrage de PHP-FPM, ou sur une installation à plusieurs hôtes ; un réglage modifié après l'écriture renvoie la page à PHP.

**Contenu et rendu**

- **HTML relu depuis les caches de PHP** : commentaires, résumés, descriptions, panneaux de tableau de bord et aide des typeaheads réutilisent le HTML que PHP a mis dans `cache_markupcache` (clés de commentaire, clés « one-off »). Rust fait donc confiance à ce cache : quiconque peut écrire dans cette table injecte du HTML dans les pages de Rust comme dans celles de PHP.
- **Coloration syntaxique** : Rust lance `pygmentize` comme PHP (`rust/crates/phab-remarkup/src/syntax.rs`, `PHAB_PYGMENTS_COMMAND`, Pygments 2.19.2 installé dans l'image `rust/Dockerfile`), sur le contenu des fichiers, diffs et commentaires, avec un délai de 15 s au-delà duquel le processus est tué et le texte affiché échappé. À vérifier : les arguments (nom de lexer choisi depuis le nom de fichier ou `syntax.filemap`), l'entrée sur stdin, la sortie réinjectée dans la page après nettoyage.
- **Notebooks Jupyter** (`rust/crates/phab-web/src/jupyter.rs`) : sorties HTML et JavaScript échappées comme `phutil_tag()`, images en URI `data:`. À vérifier : les types MIME acceptés en `data:`, le Markdown affiché comme texte.
- **Suggestions, lint, couverture, propriétés de fichiers et documents JSON** dans les changesets : nouveau rendu côté Rust.
- **Commentaires modifiés** dans le fil d'activité : Rust montre la version que PHP avait mise en cache, comme PHP.

**Écritures nouvellement routées vers Rust** (formulaires) : couper les notifications d'une révision, le dialogue des politiques personnalisées, l'ordre des requêtes enregistrées et la désactivation des requêtes intégrées, la création et la modification des espaces, les formulaires de plans et d'étapes de build et de webhooks, la désactivation et le refus d'utilisateurs. Chacun vérifie le jeton CSRF et laisse à PHP les cas non portés avant toute écriture.

**Tâches de fond** : `phab-worker` ferme maintenant les révisions par commit (`DiffusionUpdateObjectAfterCommitWorker`) : il lit le diff du commit avec `git`, crée des fichiers temporaires pour les binaires, et écrit avec l'éditeur de transactions comme acteur du commit.

**Ajouts du 13 décembre** (après `6814fea5ad`, éditeur de révisions et pages d'erreur) :

- **« Commandeer »** (`rust/crates/apps/differential/src/edit.rs`, `plan_commandeer()`) : l'acteur devient l'auteur de la révision (`authorPHID`), donc reçoit les droits implicites de l'auteur (voir et modifier toujours, `rust/crates/apps/differential/src/storage.rs`). Rust exige `CAN_EDIT` avant, comme PHP pour les actions du groupe « révision », refuse les révisions publiées et sa propre révision avec le texte de PHP, et laisse à PHP la combinaison avec d'autres actions. L'ancien auteur devient relecteur (`edit/reviewers.rs`, `swapped()`), sans la validation « l'auteur ne peut pas relire » (effet de bord voulu, comme `setIsCommandeerSideEffect()`).
- **« Reopen »** : seulement si `differential.allow-reopen` est vrai (faux par défaut et à Mozilla) et avec `CAN_EDIT`.
- **Plusieurs actions dans une écriture** (`plan_review_actions()`) : chaque action est validée contre la révision d'avant l'écriture, comme PHP ; une seule refusée refuse tout. L'auto-acceptation suit `differential.allow-self-accept` (faux par défaut).
- **Écritures sans effet** : Conduit, le formulaire d'édition, l'action « Subscribe », `project.edit`, les formulaires de projets et de règles Herald enregistrent maintenant l'objet (date de modification), une transcription Herald et une tâche de publication sans transaction, comme PHP (`saves_without_effect()`, `rust/crates/apps/project/src/editor.rs`, `rust/crates/apps/herald/src/editor.rs`). Les vérifications de capacité s'appliquent avant, comme pour une écriture avec effet.
- **Dialogues « sans effet » du formulaire de commentaire** (`rust/crates/phab-web/src/web_edit.rs`, `no_effect_dialog()`) : la page renvoie les champs du POST en champs cachés (`getPassthroughRequestParameters()`, triés comme PHP) pour le bouton « continuer », dont le POST (`__continue__`) reste chez PHP. Rien n'est écrit avant.
- **Exceptions de politique** (`rust/crates/phab-web/src/error_pages.rs`, `explanation()`) : pour un objet ou une application que le lecteur voit, la page liste désormais les règles d'une politique personnalisée (`RulesView`, noms des utilisateurs et projets des règles, « Restricted Project » pour ceux qu'il ne voit pas) et nomme le projet d'une politique de projet par sa poignée (« Restricted Project » s'il est invisible), exactement comme `rejectObject()` de PHP. Pour un objet que le lecteur ne voit pas, l'explication reste opaque. À vérifier : que les poignées des règles sont bien chargées avec le lecteur (`load_handles()`), comme dans PHP.

**Ajouts du 14 décembre** (après `c1c9e8dad2`) :

- **Bouton « continuer » des dialogues « sans effet »** (`rust/crates/phab-web/src/web_edit.rs`, `__continue__` ; `edit.rs`, `continues_on_no_effect()`) : le POST est maintenant écrit par Rust, qui retire ce qui n'a pas d'effet et enregistre la révision comme PHP. Le jeton CSRF et les capacités sont vérifiés comme pour un commentaire ordinaire. Un commentaire vide avec des états d'inline en attente publie ces états seuls ; Rust exige alors `CAN_EDIT`, et laisse le reste à PHP.
- **« Commandeer » avec d'autres modifications** (titre, textes, abonnés, projets, champs personnalisés, sourdine) et **« Close » avec d'autres actions** : chaque action reste validée contre la révision d'avant l'écriture (« Close » : acceptée, `CAN_EDIT`, auteur ou `differential.always-allow-close`, comme `check_close()`), une seule refusée refuse tout. « Commandeer » avec des revues, d'autres actions ou des relecteurs reste chez PHP.
- **Tâches de fond** : une fermeture par commit sans effet (révision déjà publiée et liée au commit) enregistre maintenant la révision et met en file sa tâche de publication, comme PHP.
- **Exceptions de politique** (`rust/crates/phab-web/src/error_pages.rs`) : Rust dessine aussi celles des objets d'un espace que le lecteur ne voit pas (le refus seul, sans politique ni règles, titré « Unknown Object (Project) » comme PHP), des applications qu'il ne voit pas (« Restricted Application », la politique de vue de l'application expliquée) et des politiques étendues (révision cachée par son dépôt : sa propre politique ; diff sans révision caché par son dépôt : la politique du dépôt, aussi dans l'erreur Conduit, `diff_search.rs`). Comparées octet par octet à PHP sur la copie. À vérifier : que ces pages ne révèlent rien de plus que celles de PHP (en particulier la politique du dépôt d'un diff, que PHP montre aussi). Les recherches de projets et de dépôts et la gestion des dépôts restent chez PHP quand des espaces existent.

**Ajouts du 17 décembre** (jetons d'`arc install-certificate`, `rust/crates/phab-web/src/system/conduit_tokens.rs`, `rust/crates/phab-auth/src/conduit_token.rs`) :

- **`/conduit/token/`** (`replace_certificate_token()`) : à chaque requête, `GET` compris, Rust supprime le jeton de certificat du lecteur (`conduit_certificatetoken`) et en écrit un nouveau, 40 caractères de `random_characters()` comme `Filesystem::readRandomCharacters(40)`, puis l'affiche en clair dans la page. C'est ce que fait PHP (écritures « unguarded », sans CSRF) : une page tierce peut faire régénérer le jeton d'un utilisateur connecté (gêne pour une installation de certificat en cours), sans pouvoir lire la réponse.
- **`/conduit/login/`** (`create_commandline()`) : à chaque requête, un jeton d'API `cli-` de 32 caractères qui expire dans une heure, comme `initializeNewToken(TYPE_COMMANDLINE)`, affiché en clair dans le dialogue « Grant Account Access ». Il devient permanent à sa première utilisation (voir Conduit). Même remarque : un simple `GET` en crée un, chaque visite en ajoute un ; ceux qui ne servent pas expirent.
- **Contrôles** : haute sécurité comme `requireHighSecuritySession()` de PHP, mais Rust ne répond que si elle laisse passer sans rien écrire (session déjà en haute sécurité, ou utilisateur sans facteur) ; l'invite, et ce qu'elle écrit, restent chez PHP. Un `POST` n'est servi par Rust qu'avec un jeton CSRF valide (PHP ne le vérifie pas ; les autres passent à PHP). Style moderne, requêtes Ajax et workflow, installations en lecture seule : PHP. Réponses en `Cache-Control: no-store`, comme PHP.
- **421 avant toute écriture**, ici garanti par la structure plutôt que par convention : la page est entièrement rendue (chrome compris) avec un marqueur à la place du jeton, puis le jeton est écrit et substitué ; aucun repli n'est possible après l'écriture. Le secret n'est jamais journalisé (`Secret`, `Debug` masqué).
- À décider par l'équipe : garder ces écritures sur `GET` sans CSRF (parité, et `arc`/moz-phab ouvrent ces URL dans le navigateur) ou exiger un clic, dans les deux implémentations.

**Ajouts du 18 décembre** (actions d'administration des personnes, jetons temporaires et comptes externes) :

- **Révocation de jetons temporaires** (`/auth/token/revoke/<id|all>/`, `rust/crates/phab-web/src/settings/auth_actions.rs`, `revoke_token()`) : comme `PhabricatorAuthRevokeTokenController`, Rust ne trouve que les jetons du lecteur (`tokenResource` = son PHID), ne garde que les types révocables (`login:onetime`, `login:password`) pas encore expirés, et ne les expire (`tokenExpires` une seconde dans le passé) que sur un POST de dialogue avec un jeton CSRF valide. Un `GET` montre seulement le dialogue de confirmation. Les requêtes Ajax et les jetons CSRF invalides vont à PHP avant toute écriture.
- **Déliaison d'un compte externe** (`/auth/unlink/<id>/`, même fichier, `unlink()`) : seul le propriétaire du compte est servi (les autres reçoivent l'exception de politique de PHP) ; les liens permanents (mot de passe, fournisseurs sans `shouldAllowUnlink`) et le dernier compte utilisable pour se connecter sont refusés avec les dialogues de PHP. Un POST de dialogue (CSRF vérifié) supprime la ligne du compte ; toute autre requête, **`GET` compris**, demande un jeton de haute sécurité (`account.unlink(<PHID>)`) puis délie le compte (utilisateur et identifiants effacés), comme le contrôleur de Mozilla. Les deux terminent toutes les autres sessions du lecteur. L'invite de haute sécurité (facteurs hors session de haute sécurité) reste chez PHP ; Rust ne répond que si elle laisse passer sans rien écrire.
- **Mail de bienvenue** (`/people/welcome/<id>/`, `rust/crates/phab-web/src/people_admin.rs`, `welcome()`) : réservé aux administrateurs, comme PHP. Rust crée le jeton de connexion à usage unique (`auth_temporarytoken`, `login:onetime`, valable un jour, code = `weak_digest` HMAC de la clé et du secret du compte, `force-full-session` faux) et met en file le mail qui contient le lien `/login/once/welcome/…` en clair, dans une transaction. Ce lien contourne l'authentification jusqu'à son usage ou son expiration : c'est le comportement de PHP, la clé est tirée de `random_characters()`. Un message personnalisé ou par défaut (remarkup) reste chez PHP.
- **Approbation et renommage** (`/people/approve/<id>/`, `/people/rename/<id>/`, éditeur d'utilisateurs `rust/crates/apps/people/src/editor.rs`) : administrateurs seulement, CSRF vérifié ; le renommage exige comme PHP une session sans invite de haute sécurité (sinon PHP) et invalide le cache des clés SSH. Les mails (approbation, changement de nom) sont écrits par le code partagé `rust/crates/phab-auth/src/mail.rs`, identiques à ceux de PHP.
- **Suppression d'un utilisateur** (`/people/delete/<id>/`) : Rust ne montre que le dialogue de PHP (la commande `./bin/remove destroy`) ; il n'y a rien à écrire.
- **Profil** (`/people/editprofile/<id>/`) : `CAN_EDIT` sur l'utilisateur (soi-même, ou un administrateur pour un bot), comme PHP ; les autres cas vont à PHP.
- **`reviewhelper.request`** (Conduit) : mêmes contrôles que la page de demande déjà portée (révision visible, éligibilité, capacité) ; la requête sortante passe par le client HTTP et la liste noire de Rust. nginx ne la rejoue pas vers PHP après un délai dépassé (502/504), pour ne pas envoyer deux demandes au service.

**Ajouts du 18 décembre** (Diffusion et moteurs d'édition) :

- **Éditeur Ajax des commentaires inline des commits** (`/diffusion/inline/edit/<PHID>/`, `rust/crates/phab-web/src/diffusion/inline_edit.rs`) : `POST` seulement, jeton CSRF vérifié comme pour tout formulaire (sinon PHP), installations en lecture seule laissées à PHP. Le commit doit être visible du lecteur (`differential_commit::load_visible_by_phids`), le chemin doit lui appartenir, et seuls les brouillons de l'auteur du commentaire sont modifiés, supprimés ou restaurés (`load_for_edit()` : auteur, brouillon non publié, même commit), comme `loadCommentForEdit()` de PHP. « Done » suit la règle de PHP : l'auteur du commit sur un commentaire publié, ou l'auteur d'un brouillon sur son propre commit ; sinon PHP. La politique du commentaire est celle de son commit (`storage::Comment`). Le contenu est rendu en remarkup échappé comme PHP ; le contexte relu du cache `inline(PHID).context(v1)`, que PHP écrit, renvoie la requête à PHP plutôt que d'être réinjecté.
- **Formulaire d'édition des dépôts, page « Basics »** (`/diffusion/edit/<id>/[page/basics/]`, `rust/crates/phab-web/src/diffusion/repository_form.rs`) : le dépôt doit être visible et modifiable par le lecteur (`CAN_VIEW` puis `CAN_EDIT`, comme `newObjectQuery()` de l'EditEngine) ; jeton CSRF vérifié ; l'éditeur Rust revérifie les deux capacités et refuse les dépôts servis par un cluster. Le nom, l'indicatif et le nom court sont validés comme PHP (mêmes messages ; erreurs et doublons laissés à PHP, qui les affiche). Une description avec mentions, références ou fichiers, ou avec des métadonnées de remarkup non vides (fichiers téléversés), et tout changement des projets, restent chez PHP. Les autres pages (politiques, espaces, refs, limites…) ne sont pas servies par Rust.
- **Sous-type des formulaires de projets** (`/transactions/editengine/projects.project/subtype/<clé>/`, `rust/crates/phab-web/src/edit_engines/forms.rs`) : le formulaire doit être visible et modifiable (capacité `CAN_EDIT` de l'application Projets, comme `requireCapabilities()`), jeton CSRF vérifié ; seul le sous-type intégré `default` est accepté (sans `projects.subtypes`), tout autre passe à PHP.
- **Installation d'un tableau de bord sur un menu** (`/dashboard/install/<id>/<workflow>/[<mode>/]`, `rust/crates/phab-web/src/dashboards/install.rs`) : seulement les `POST` avec un jeton CSRF valide, sur un tableau de bord visible du lecteur (comme `PhabricatorDashboardQuery`). Le menu global de l'accueil et des favoris exige `CAN_EDIT` sur l'application (`canInstallToGlobalMenu()`), sinon le dialogue « No Permission » de PHP ; le menu personnel est celui du lecteur (`customPHID`). Un projet ou un portail doit être visible et modifiable par le lecteur, et la confirmation (`confirm`) présente. L'élément est écrit sans transaction, comme PHP, et sa tâche de publication mise en file. Les dialogues (qui n'écrivent rien) restent chez PHP.

**Ajouts du 19 décembre** (Herald, réglages, drapeaux, espaces) :

- **Requêtes workflow (JX.Workflow) servies par Rust** (`rust/crates/phab-web/src/workflow.rs`) : le dialogue du drapeau (`/flag/edit/<PHID>/`), la suppression d'un drapeau (`/flag/delete/<id>/`), la désactivation d'une règle Herald (`/herald/disable/<id>/<action>/`) et l'archivage d'un espace (`/spaces/{archive,activate}/<id>/`), ouverts depuis le menu de droite. Comme PHP, le jeton CSRF est lu dans le corps (`__csrf__`) ou, à défaut, dans l'en-tête `X-Phabricator-Csrf` que pose le script ; une requête Ajax d'un autre site ne peut pas poser cet en-tête sans CORS. Tous les contrôles (POST, pas de `__hisec__`, `__form__` quand un formulaire est attendu, jeton valide, carte Celerity, URI de base) sont faits avant d'écrire ; sinon PHP (421). Quicksand et les requêtes sans `__ajax__` restent chez PHP.
- **Suppression d'un drapeau par le lien du workflow** : le lien poste sans formulaire (`__form__` absent), comme PHP qui supprime sur toute requête munie d'un jeton CSRF. Rust n'accepte que le POST avec jeton valide et seulement pour un drapeau du lecteur (les autres vont à PHP, qui répond 400) ; un `GET` workflow va à PHP.
- **Éditeur de règles Herald au style Phabricator** (`rust/crates/phab-web/src/herald/rule_form.rs`) : mêmes contrôles que l'éditeur déjà porté (règle visible et modifiable, CSRF des posts, règles d'objet laissées à PHP). La page réinjecte les valeurs postées (nom, expressions régulières, jetons) dans le HTML et dans la configuration JSON du script : tout est échappé (`escape` dans le HTML ; dans la configuration, `<` et `>` deviennent `\u003c` et `\u003e` comme `encodeJSONForHTTPResponse()` de PHP, ce qui empêche de fermer la balise `<script>`) ; les scénarios de parité postent `<b>&</b>` et des expressions invalides contenant `<bad> &`. Les noms des règles proposées comme dépendances sont limités aux règles que le lecteur voit (`visible_rules`), comme `HeraldRuleQuery` de PHP.
- **Panneaux « Temporary Tokens » et « Activity Logs » des réglages** (`rust/crates/phab-web/src/settings/lists.rs`, `rust/crates/phab-web/src/people_logs.rs`, style Phabricator seulement) : lecture seule, sur les réglages du lecteur lui-même (`load_target()` refuse les autres comptes comme avant). Les jetons listés sont ceux dont `tokenResource` est le lecteur ; le bouton « Revoke » n'apparaît que pour les types révocables non expirés, la révocation reste le contrôleur déjà porté. Le journal ne montre que les entrées où le lecteur est l'acteur ou l'utilisateur concerné (`withRelatedPHIDs()`), et l'adresse IP suit `getRemoteAddressForViewer()` (cachée quand un autre acteur, un administrateur par exemple, a agi sur le compte) ; plus d'une page d'entrées va à PHP.

**Ajouts du 19 décembre** (menus de profil : accueil, favoris, projets ; `rust/crates/phab-web/src/profile_menu/`, `rust/crates/phab-web/src/workflow.rs`) :

- **Requêtes de workflow (Ajax)** des actions de la page « Configure Menu » (`hide/`, `default/`, `reorder/`, et les envois des formulaires `new/`, `edit/`, `builtin/` sous `/home/menu/`, `/favorites/menu/` et `/project/<id>/item/`) : Rust y répond désormais par le JSON de PHP (`{"dialog": …}` ou `{"redirect": …, "close": null}`) au lieu de les renvoyer à PHP. Les contrôles d'accès sont inchangés et faits avant la réponse : application installée et visible, objet du menu visible, `CAN_EDIT` sur l'élément (les éléments personnels n'appartiennent qu'au lecteur, `customPHID` = son PHID ; les éléments globaux exigent `CAN_EDIT` sur l'application Accueil ou Favoris, ou sur le projet), mode d'édition permis (sinon 404, comme PHP).
- **CSRF** (`workflow::validate_csrf()`) : comme `validateCSRF()` de PHP, le jeton est lu dans `__csrf__`, ou, quand ce champ est vide, dans l'en-tête `X-Phabricator-Csrf` que `JX.Request` envoie ; c'est ainsi que le glisser-déposer du réordonnancement est accepté. Un jeton invalide renvoie à PHP (421) avant toute écriture, qui affiche son exception. Un envoi n'écrit que si c'est un `isFormPost()` (`__form__` présent, sans `__hisec__`) avec un jeton valide ; tout autre `POST` ne fait qu'afficher le dialogue, comme PHP. Le réordonnancement n'accepte que des `POST`.
- **Dialogues au style Phabricator** (requêtes sans Ajax) : la page de PHP avec les miettes du contrôleur ; rien n'est écrit avant.
- **Restent chez PHP** : les requêtes Quicksand, les portails (workflow et dialogues au style Phabricator, hors du périmètre de cet agent), le dialogue du formulaire d'un élément, les erreurs de validation, et les menus avec des éléments non portés.
- **Motivateurs** (`PhabricatorMotivatorProfileMenuItem`, menu d'accueil seulement) : création et modification par le formulaire existant, sans contrôle nouveau ; la source n'est pas validée (PHP ne la valide pas non plus) et n'est jamais rendue telle quelle (le nom affiché vient d'une liste fixe).
- **Un seul module de workflow** (fusion avec le lot Herald, réglages, drapeaux, espaces) : `workflow.rs` sert les deux lots avec le même contrôle CSRF (`csrf_token()` : `__csrf__`, ou l'en-tête quand ce champ est vide au sens de `empty()` de PHP, `""` ou `"0"`) et les mêmes vérifications avant d'écrire (`resources()` : pas de Quicksand, `__ajax__` présent, lecteur en anglais avec le post-processeur par défaut, bloc de métadonnées numérique, carte Celerity, URI de base). Les envois Ajax des menus font désormais ces vérifications avant d'écrire (avant la fusion, la langue du lecteur et le bloc de métadonnées n'étaient pas vérifiés, et une réponse impossible ne se voyait qu'après l'écriture) ; un `__csrf__=0` avec un en-tête valide, renvoyé à PHP par le lot Herald, est accepté comme PHP le fait.

**Ajouts du 19 décembre** (Diffusion) :

- **Catch-all des URI de dépôts** (`DiffusionRepositoryDefaultController`, `rust/crates/phab-web/src/diffusion/default.rs`, location `nginx/rust-web.conf` avec une assertion négative qui reprend les routes de PHP) : `/diffusion/2`, `/source/x.git`, `/source/x.git/info/refs`, `/diffusion/2/edit/dangerous/`… Rust charge le dépôt comme toute page Diffusion (`load_repository()` : application Diffusion requise, 404, exception de politique pour un dépôt invisible, puis la redirection vers le chemin canonique de `getCanonicalPath()`), puis redirige vers l'URI du dépôt. Aucune écriture. La redirection ne contient que le chemin du dépôt (jamais la chaîne de requête ni un hôte venu de la requête) ; un dépôt invisible donne la même page d'exception que PHP, ce qui ne révèle rien de plus. Les `POST`, les requêtes Ajax et Quicksand (paramètres `__…`, PHP répond en JSON) et les chemins que nginx normalise (`%`, `//`, `.`, `..`, caractères non imprimables : PHP voit le chemin décodé) vont à PHP. Les clients Git n'envoient pas le cookie `phab_ui`, ils restent chez PHP (qui ne sert plus les dépôts depuis le bug 2077950).
- **Formulaire d'édition des dépôts, pages « Limits », « Branches », « Staging Area » et « Text Encoding »** (`/diffusion/edit/<id>/page/<page>/`, `repository_form.rs` ; éditeur `rust/crates/apps/diffusion/src/repository_edit.rs`, aussi pour `diffusion.repository.edit` en Conduit) : mêmes contrôles que « Basics » (`CAN_VIEW` puis `CAN_EDIT`, CSRF, dépôts de cluster refusés). Ce qu'elles écrivent agit sur le démon de mise à jour : délai de clone (`limit.copy`, entier ≥ 0 ; les autres valeurs, que PHP refuse, vont à PHP), branche par défaut, règles de fetch (sans `:` ; refspec `+X:X` côté démon), refs permanentes et suivies (les fonctions `regexp(...)`, que PHP compile, et les entiers vont à PHP), URI de la zone de staging (seulement `http`, `https` et `git` avec un hôte et un chemin simples, que `assertValidRemoteURI()` accepte ; `ssh`, `file` et le reste vont à PHP, qui refuse notamment `file://`) et encodage (une liste fermée de noms qu'`mb_convert_encoding()` accepte). À vérifier : que ces règles sont bien au moins aussi strictes que celles de PHP (elles ne servent qu'à décider de laisser la requête à PHP). Politiques, espaces et symboles restent chez PHP.
- **Révisions des commits** (page d'un commit, historique, comparaisons : `commit_page.rs`, `history_page.rs`, `commit_list::revision_items()`) : seules les révisions que le lecteur voit sont affichées, par les poignées chargées avec le lecteur (`load_handles()`, comme `loadRevisionMapForCommits()` et `loadViewerHandles()`). Sur la page d'un commit, une révision invisible (PHP afficherait une poignée « Restricted ») ou plusieurs révisions renvoient la page à PHP.

**Vérification** : sur une copie du stack de développement, les formulaires web (633 scénarios) et Conduit (776) ne montrent aucune différence avec PHP ; sur le stack lui-même, les pages du style par défaut n’en montrent aucune hors un emoji mal importé. Cette parité montre que Rust fait comme PHP, pas que PHP est sûr.

**Non vérifié** : Lando et les bots de CI (`mozilla/code-review`) n'ont jamais été lancés contre Rust, alors que leurs méthodes d'écriture (`differential.revision.edit`, `harbormaster.*`, `differential.createinline`…) sont routées vers Rust. Seul moz-phab l'a été.

**Ajouts du 19 décembre** (Harbormaster et recherche) :

- **Recherche du bandeau** (`POST /search/`, `rust/crates/phab-web/src/system/search.rs`, `search_post()`, et `saved_query_store.rs`) : comme `PhabricatorSearchController`, Rust enregistre la requête de recherche plein texte (une ligne `search_savedquery`, politique publique comme toutes les requêtes enregistrées, clé = condensat de la classe du moteur et des paramètres) puis redirige vers ses résultats, que PHP affiche. PHP écrit cette ligne hors du garde d'écriture (« unguarded »), donc **sans vérifier le jeton CSRF**, et même sur un `GET` ; Rust n'écrit que sur un POST de formulaire avec un jeton CSRF valide, et laisse tout le reste à PHP (qui l'écrit). Une page tierce peut donc toujours faire enregistrer des requêtes à un utilisateur connecté, via PHP : sans effet visible (la ligne n'est liée à personne), mais elle remplit la table. Une requête enregistrée comme portée (`search:scope`) est lue quel que soit son auteur, comme PHP (politique publique) ; seules celles du moteur de recherche plein texte sont servies par Rust. Les sauts (`D123` vers la révision) passent par le chargement des descripteurs avec les politiques du lecteur : une révision qu'il ne voit pas n'est pas un saut, et Rust laisse alors la recherche à PHP.

**Ajouts du 20 décembre** (Projets ; `rust/crates/phab-web/src/project_edit.rs`, `project_members.rs`, `project_edit_page.rs`, éditeur `rust/crates/apps/project/src/editor.rs`) :

- **Requêtes de workflow (JX.Workflow) des dialogues de projets** : rejoindre et quitter (`/project/update/<id>/{join,leave}/`), suivre (`/project/{watch,unwatch}/<id>/`), ajouter et retirer des membres ou des observateurs, couper le courrier, archiver, verrouiller, et le dialogue avant le premier sous-projet. Les liens des pages de PHP sont des liens de workflow : Rust répond désormais par le JSON de PHP (dialogue ou redirection) au lieu de renvoyer à PHP. Le contrôle CSRF est celui du module partagé `workflow.rs` (`__csrf__`, ou l'en-tête `X-Phabricator-Csrf` quand ce champ est vide) ; seul un `isFormPost()` (`__form__` présent, sans `__hisec__`, jeton valide) écrit, tout autre `POST` de workflow n'affiche que le dialogue, comme PHP. Les contrôles d'accès sont ceux d'avant et précèdent toute écriture : projet visible, `CAN_EDIT` pour ajouter, retirer, archiver et verrouiller (et `project.can.lock` pour verrouiller), `CAN_JOIN` pour rejoindre (les éditeurs l'ont toujours), `CAN_EDIT` pour quitter un projet verrouillé ; suivre et couper son propre courrier ne demandent aucune capacité, comme dans PHP (PHI1024). Un jeton invalide, Quicksand, une requête sans `__ajax__` et toute requête de workflow qui finirait en erreur (404, exception de politique, dont PHP renvoie un dialogue JSON que Rust ne dessine pas) vont à PHP (421) avant d'écrire.
- **Projets archivés** : l'éditeur accepte maintenant leurs membres, observateurs, courrier coupé, verrou et image. PHP n'a pas de règle particulière pour eux ; seule l'ancienne valeur de la couleur diffère (`getColor()` répond `disabled`), ce que Rust reproduit. Le formulaire d'édition d'un projet archivé reste chez PHP.
- **Sous-projets, jalons et parents** : seules les actions ci-dessus (membres, observateurs, courrier, statut, verrou, image par défaut) sont écrites par Rust, avec les mêmes contrôles de politique (`policy.rs` donnait déjà aux jalons les politiques de leur parent et comptait les membres d'un sous-projet parmi ceux de ses ancêtres). Les membres d'un parent ou d'un jalon ne se modifient pas (erreur de validation de PHP : renvoyé à PHP ; les dialogues « Unsupported Project » et « Membership Immutable » de PHP sont reproduits). Changer les membres d'un sous-projet réécrit les membres matérialisés du sous-projet puis de chacun de ses ancêtres, comme `PhabricatorProjectsMembershipIndexEngineExtension` ; ces membres matérialisés décident de la politique « Project Members » des objets, donc une erreur ici donnerait ou retirerait un accès : les scénarios `project-hierarchy-alice.json` comparent ces lignes avec PHP. Un graphe de projets cassé (boucle, ancêtre absent) annule la transaction et renvoie à PHP. Le dialogue « Watching Ancestor » (sous-projet dont le parent est suivi), le courrier des parents et jalons, le formulaire d'édition et la création des sous-projets et jalons restent chez PHP.
- **Image de projet** (`POST /project/picture/<id>/`) : seul le choix de l'image par défaut (`phid` = `PHID-VOID-…`) est écrit par Rust, une transaction `project:image` vers aucune image, après `CAN_VIEW` et `CAN_EDIT` et le jeton CSRF. Rust vérifie avant d'écrire que la requête de PHP (`needImages()`) ne créerait pas de fichier intégré manquant (sinon PHP). Le formulaire, les envois de fichiers et les autres images (miniatures faites par la bibliothèque d'images de PHP) restent chez PHP, qui reçoit le corps du `POST` tel quel (nginx rejoue le 421).

**Ajouts du 20 décembre** (Files) :

- **Mesure des images téléversées** (`rust/crates/apps/files/src/image.rs`) : quand PHP mesurerait une image (`updateDimensions()` avec GD), Rust lit lui-même la largeur et la hauteur des fichiers PNG, GIF et JPEG, au lieu de passer la main à PHP comme avant. C'est un analyseur de données non fiables (tout utilisateur peut téléverser) : sans `unsafe`, chaque lecture est bornée (tranches vérifiées, longueurs de blocs comparées à ce qui reste), les données sont limitées à 4 Mo, l'image décodée par GD à 56 Mo (au-delà, PHP), et la décompression zlib des PNG se fait par blocs de 64 Kio en vérifiant qu'elle ne dépasse jamais la taille que l'en-tête annonce (pas de bombe de décompression). Rust ne mesure que ce qu'il peut prouver que GD décode : tout fichier inhabituel (blocs inconnus ou mal formés, JPEG progressif ou arithmétique, GIF dont la première image ne couvre pas l'écran…) va à PHP avant toute écriture. Un oracle (`tests/oracle/images.php`, 243 fichiers générés, sains et cassés) vérifie que Rust ne donne jamais d'autres dimensions que GD. Un écart non couvert par l'oracle ne changerait que les métadonnées `width`/`height` du fichier (taille d'affichage des vignettes), pas sa visibilité ni le type servi. Le seuil mémoire a été choisi après avoir vérifié sur le stack de développement qu'une image de 94 Mo décodés passe encore dans la limite de 128 Mo de PHP ; une image que PHP ne pourrait pas décoder faute de mémoire (erreur fatale, aucun fichier) reste chez PHP.
- **Types de contenu et limites de téléversement** : inchangés. Le type MIME vient toujours de libmagic (`PHAB_MIME_COMMAND`), comme `finfo` chez PHP ; les limites (`upload_max_filesize` du formulaire, limite de corps de nginx, seuil des fichiers découpés) restent celles de PHP, et le CSRF des glisser-déposer (en-tête `X-Phabricator-Csrf`) est vérifié comme avant.
- **Pages de fichier avec un moteur choisi ou des lignes surlignées** (`/F<id>$<lignes>`, `/file/view/<id>/[<moteur>/][$<lignes>]`, `rust/crates/phab-web/src/files/page.rs`) : lecture seule, mêmes contrôles de visibilité que `/F<id>`. La clé de moteur venue de l'URL n'est jamais réinjectée : seule une clé connue et capable de rendre le fichier est retenue, sinon le premier moteur (comme PHP). La plage de lignes est numérique et bornée à 1000 lignes comme `parseURILineRange()` ; un nombre que PHP tronquerait va à PHP.
- **Chronologie des pages de fichier** (`files/page.rs`) : les transactions de nom et de texte alternatif (`file:name`, `file:alt`) sont affichées comme PHP, valeurs échappées ; les autres transactions (politiques, abonnés, commentaires) et les fichiers créés par le formulaire vont à PHP. La visibilité du fichier est vérifiée avant, comme pour la page sans chronologie.
- **Dialogue « Detach File »** (`/file/ui/detach/<objet>/<fichier>/`, `files/curtain.rs`), désormais routé vers Rust : le dialogue seul (requêtes de workflow Ajax et page), en lecture seule. L'objet est chargé avec les politiques du lecteur (404 sinon) ; un fichier que Rust voit restreint (qui pourrait être visible via l'objet, ce que les descripteurs de Rust ignorent), un utilisateur comme objet et un jeton CSRF invalide vont à PHP. Le POST confirmé, qui détache le fichier (transaction `core:file` par l'éditeur de l'objet), va toujours à PHP avant toute écriture ; un POST de formulaire sans `__dialog__` ne fait que réafficher le dialogue, comme PHP.

**Ajouts du 20 décembre** (transactions et moteurs d'édition ; `rust/crates/phab-web/src/transactions.rs`, `comment_edit.rs`, `workflow.rs`, `edit_engines/forms.rs`, `edit_engines/fields.rs`) :

- **Dialogues des transactions de révisions en workflow** (`/transactions/{detail,history,raw,edit,remove,old,new}/<PHID>/`, requêtes `JX.Workflow` des chronologies de PHP) : Rust répond par le dialogue seul (`{"dialog": …}`) avec exactement les contrôles des pages déjà portées (application Differential, révision visible, transaction et commentaire visibles). Les refus (404, exceptions de politique, 400) ne sont pas dessinés en Ajax : PHP répond (421). Comme PHP, le dialogue de modification d'un commentaire s'affiche sans vérifier `CAN_EDIT` (seul l'envoi l'exige).
- **Détails des modifications des règles Herald et des formulaires** (`/transactions/detail/PHID-XACT-{HRUL,FORM}-…/`, page et dialogue) et **événements anciens de la chronologie d'une règle Herald** (`/transactions/showolder/PHID-HRUL-…/`) : lecture seule. Application Herald requise, règle visible du lecteur (`visible_rules`, comme `HeraldRuleQuery`), règles d'objet laissées à PHP ; formulaire visible (application de son moteur utilisable, politique de vue du formulaire, comme `PhabricatorEditEngineConfigurationQuery`) ; et la politique de vue de la transaction elle-même. Une règle ou un formulaire invisible n'est pas refusé par Rust : PHP répond. Le JSON affiché est l'ancienne et la nouvelle valeur de la transaction, échappé.
- **Modification et suppression d'un commentaire depuis le dialogue** (POST Ajax avec `__form__`) : mêmes contrôles qu'avant les dialogues (le lecteur est l'auteur du commentaire, donc `CAN_EDIT` de la transaction ; ni MFA, ni effets remarkup, ni abonnement implicite ; commentaire non supprimé), plus `workflow::check_post()` : jeton CSRF du champ `__csrf__` ou de l'en-tête `X-Phabricator-Csrf`, pas de `__hisec__`, Ajax. Tout est vérifié avant d'écrire ; la réponse est le `AphrontAjaxResponse` vide de PHP (`[]`).
- **Dialogues des formulaires des moteurs d'édition en workflow et en style Phabricator** (`/transactions/editengine/<moteur>/{disable,defaultcreate,defaultedit,save,sort,reorder,lock,subtype}/…`, `edit_engines/forms.rs`) : les contrôles d'accès sont ceux des routes déjà portées, inchangés : application des moteurs (`PhabricatorTransactionsApplication`) et application du moteur utilisables, formulaire visible, et `CAN_EDIT` de l'application du moteur pour les bascules, l'ordre et le verrouillage des champs, le sous-type (comme `requireCapabilities(CAN_VIEW, CAN_EDIT)` de PHP) ; `save/` n'exige que la vue, comme PHP ; `sort/` exige en plus la politique de création du moteur (utilisateurs pour les révisions, `CAN_EDIT` de l'application pour les formulaires de formulaires ; Files et projets laissés à PHP). Les refus (404, exceptions de politique) des requêtes workflow ne sont pas dessinés en Ajax : PHP répond (421). Les envois (`__form__` en Ajax) passent par `workflow::check_post()` (jeton CSRF du champ ou de l'en-tête `X-Phabricator-Csrf`, pas de `__hisec__`) avant toute écriture ; la réponse est la redirection Ajax de PHP (`{"redirect": …, "close": null}`). Les envois hors workflow gardent `web_edit::check_form_post()`. Les champs listés par les dialogues de l'ordre et des verrous viennent d'un catalogue figé (`catalog/editengine.json`) : si la configuration du serveur (`differential.fields`, champs personnalisés des projets, sous-types…) diffère de celle du catalogue, Rust laisse le dialogue à PHP. Les verrous enregistrés ne sont pas vérifiés contre la liste des champs (PHP non plus) : un champ inconnu est conservé tel quel.

**Ajouts du 20 décembre** (Tableaux de bord et portails ; `rust/crates/phab-web/src/dashboards/`, `profile_menu/`, éditeur `rust/crates/apps/dashboard/src/edit.rs`) :

- **Requêtes de workflow des menus de portail** (`/portal/view/<id>/{hide,default,reorder,edit,new,builtin}/…`) : traitées comme celles des menus d'accueil, des favoris et des projets (ajouts du 19 décembre), avec le même contrôle CSRF de `workflow.rs` (`__csrf__`, ou l'en-tête `X-Phabricator-Csrf` quand ce champ est vide) et les mêmes contrôles d'accès avant d'écrire : portail visible, `CAN_EDIT` sur le portail pour ses éléments (globaux ; les portails n'ont pas d'éléments personnels). Les dialogues au style Phabricator n'écrivent rien.
- **Dialogues des contrôleurs de tableaux de bord** (`dashboards/dialogs.rs`) : archiver ou réactiver un tableau de bord ou un panneau, retirer un panneau d'un tableau de bord, et les opérations sur les onglets (retirer, déplacer, renommer). Rust répond aux requêtes de workflow par le JSON de PHP ; contrôles inchangés (objet visible et modifiable, sinon l'erreur de PHP ou 421 pour une requête de workflow). **Déplacer un onglet** : PHP écrit sur toute requête munie d'un jeton CSRF valide (`hasCSRF()`, sans `__form__`), car le lien de déplacement est un lien de workflow ; Rust n'écrit que sur un `POST` de workflow dont l'en-tête porte un jeton valide, et renvoie le reste à PHP. Un `POST` qui n'est pas un envoi de formulaire n'affiche que le dialogue.
- **Création de tableaux de bord et de panneaux texte et à onglets** (`/dashboard/edit/`, `/dashboard/panel/edit/?panelType=text|tabs`) et **modification du texte et des politiques** des panneaux et tableaux de bord existants : seulement des `POST` de formulaire avec un jeton CSRF valide. Rust n'écrit que trois politiques : « All Users » (`users`), « Administrators » (`admin`) si l'acteur est administrateur, et le PHID de l'acteur lui-même ; toute autre politique (publique, projets, politiques personnalisées, autres utilisateurs) va à PHP, qui valide notamment qu'un utilisateur ne s'enlève pas le droit de modifier. Ces trois valeurs incluent toujours l'acteur, donc il ne peut pas se verrouiller dehors. Un texte qui contient des références (mentions `@`, objets, fichiers, `{…}`) va à PHP, pour ne pas rater les effets de bord de PHP (abonnements, fichiers attachés). Un panneau créé depuis un tableau de bord (`contextPHID`) exige que ce tableau de bord soit visible et modifiable par l'acteur (PHP répond 404 sinon : renvoyé à PHP), et la liste des panneaux est vérifiée avant de créer le panneau. Les formulaires configurés, les paramètres de requête (`template`…), les étiquettes et les panneaux de requête vont à PHP.
- **Panneau de requête installé depuis une recherche** (`POST /dashboard/panel/install/<moteur>/<requête>/`) : Rust crée le panneau et l'ajoute au tableau de bord choisi, après un `isFormPost()` avec jeton valide (ou un envoi de workflow avec l'en-tête), et seulement si le tableau de bord est visible et modifiable (PHP plante sur un tableau de bord introuvable : renvoyé à PHP). La classe du moteur doit figurer dans la liste fixe des moteurs de recherche de PHP (`SEARCH_ENGINES`, comme `getAllEngines()`) ; la clé de requête est enregistrée telle quelle, comme PHP, et n'accorde rien : le rendu du panneau exécute la requête avec les politiques du lecteur. Le panneau est visible de tous les utilisateurs et modifiable par son auteur (`initializeNewPanel()`). Le dialogue (sélecteur de tableau de bord) et ses erreurs restent chez PHP.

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
- [ ] Les pages « You Shall Not Pass » dessinées par Rust révèlent-elles quoi que ce soit de plus que celles de PHP (noms dans les règles d'une politique, objets d'un espace) ?
- [ ] Faire confiance au HTML de `cache_markupcache` écrit par PHP est-il acceptable, ou faut-il que Rust rende tout lui-même ?
- [ ] Le lancement de `pygmentize` (arguments, entrée, délai, sortie réinjectée) est-il sûr pour du contenu arbitraire ?
- [ ] Le compte de problèmes de configuration lu dans le cache, qui peut être périmé, est-il acceptable pour les administrateurs, ou PHP doit-il écrire une information de plus (par exemple l'heure de démarrage du pool) ?
- [ ] Les écritures que Lando et la CI envoient doivent-elles rester routées vers Rust avant un test de contrat avec ces clients ?
- [ ] `/conduit/token/` et `/conduit/login/` écrivent un jeton sur un simple `GET`, sans CSRF, comme PHP : garde-t-on ce comportement, ou demande-t-on une confirmation (dans PHP aussi) ?
- [ ] `/auth/unlink/<id>/` délie un compte sur un simple `GET` (après le jeton de haute sécurité, sans CSRF), comme le contrôleur de Mozilla : garde-t-on ce comportement, ou exige-t-on un POST (dans PHP aussi) ?
- [ ] Le lien de connexion à usage unique du mail de bienvenue (valable un jour, envoyé en clair par mail) est-il acceptable en production, ou faut-il réduire sa durée ?
- [ ] `/search/` enregistre une requête sans CSRF, même sur un `GET` (PHP) : faut-il exiger un jeton dans PHP aussi, ou limiter le nombre de requêtes enregistrées ?
- [ ] Accepter le jeton CSRF dans l'en-tête `X-Phabricator-Csrf` (comme PHP) pour les écritures des menus de profil est-il acceptable, ou faut-il exiger le champ `__csrf__` (dans PHP aussi) ?
- [ ] Les 76 méthodes Conduit de lecture, aujourd'hui en mode shadow (PHP répond, Rust compare sans différence), peuvent-elles être servies par Rust ?
