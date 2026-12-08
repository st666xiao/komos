-- Generated and sidecar posters have no row in custom_thumbnail.
-- Every selection change versions the cover so its previous cache key cannot be reused.
CREATE TABLE catalog_thumbnail_choice (
    owner_kind TEXT NOT NULL CHECK(owner_kind IN ('book', 'series')),
    owner_id TEXT NOT NULL,
    source TEXT CHECK(source IN ('GENERATED', 'SIDECAR')),
    revision TEXT NOT NULL,
    PRIMARY KEY (owner_kind, owner_id)
);

CREATE TRIGGER catalog_thumbnail_choice_delete_book AFTER DELETE ON book BEGIN
    DELETE FROM catalog_thumbnail_choice WHERE owner_kind='book' AND owner_id=OLD.id;
END;
CREATE TRIGGER catalog_thumbnail_choice_delete_series AFTER DELETE ON series BEGIN
    DELETE FROM catalog_thumbnail_choice WHERE owner_kind='series' AND owner_id=OLD.id;
END;
