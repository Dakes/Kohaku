# Spec Delta

## MODIFIED Requirements

### Requirement: Project fields

A project SHALL have:

- `slug`: `[a-z0-9][a-z0-9-]{0,39}`, unique, set at creation and never changed;
- `name`: 1–80 Unicode scalar values after removing surrounding whitespace, single line;
- `public_host`: optional, see "Custom domains";
- switches, each off unless the admin turns it on: `screenshots_enabled`,
  `features_enabled` (reporters may file feature requests as well as bugs),
  `require_email` (reporters verify an email address), and `plus_one_enabled`, which is on
  for a new project;
- `privacy_notice`: optional plain text of at most 1024 bytes of UTF-8 after line endings are
  normalized to LF;
- `security_contact`: optional, at most 254 Unicode scalar values, single line;
- `theme`: one of `amber`, `green`, `teal`, `blue`, `indigo`, `violet`, `pink` and
  `graphite` (web-ui: Project themes), `amber` for a new project. The settings form SHALL
  always submit it; a missing or other value SHALL be answered 422 naming the field.

"Single line" SHALL mean no character of Unicode category Cc, no U+2028 or U+2029, and none of
the invisible or bidirectional format characters U+00AD, U+061C, U+180E, U+200B–U+200F,
U+202A–U+202E, U+2060–U+2064, U+2066–U+206F, U+FEFF, U+FFF9–U+FFFB and U+E0000–U+E007F.
`privacy_notice` SHALL follow the same rule except that LF is allowed. A violation SHALL
be answered 422 with the form and a message naming the field, changing nothing. Project ids
SHALL never be reused, even after deletion.

#### Scenario: Attacker-controlled text cannot hide in a project name

- **WHEN** the admin's browser submits a name containing U+202E, a zero-width space, a tab or a line feed, or 81 characters, or a slug `Demo`, `-demo` or 41 characters long
- **THEN** each gets 422 naming the field and no project is created or changed

#### Scenario: Defaults of a new project

- **WHEN** the admin creates project `demo` named `Demo app` with no other input
- **THEN** it has no custom domain, screenshots, feature requests and email verification are off, +1 is on and its theme is `amber`

#### Scenario: Attacker-controlled theme values

- **WHEN** the admin's browser submits the settings with theme `Teal`, `teal` with a trailing space, `teal" onload="x`, an empty value, none, or two `theme` fields
- **THEN** each gets 422, the project is unchanged and no audit entry is written; all but the last name the field (two fields get the generic 422 of any malformed form)
- **AND** a valid change to `teal` records one `project.update`
