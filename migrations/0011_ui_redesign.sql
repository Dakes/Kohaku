-- Schema 11 (change ui-redesign): a colour theme per project (web-ui: Project themes).
-- The names are the CSS themes of static/kohaku.css; amber is Kohaku's own.
ALTER TABLE projects ADD COLUMN theme TEXT NOT NULL DEFAULT 'amber' CHECK (theme IN ('amber',
    'green', 'teal', 'blue', 'indigo', 'violet', 'pink', 'graphite'));
