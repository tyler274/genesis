//! Typed SeaORM 2.0 entities for Calibre 9.x `metadata.db` (schema version 28).

pub mod books {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "books")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub title: String,
        pub sort: Option<String>,
        pub timestamp: Option<String>,
        pub pubdate: Option<String>,
        pub series_index: f64,
        pub author_sort: Option<String>,
        pub path: String,
        pub uuid: Option<String>,
        pub has_cover: Option<bool>,
        pub last_modified: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(has_many = "super::books_authors_link::Entity")]
        BooksAuthorsLink,
        #[sea_orm(has_many = "super::books_tags_link::Entity")]
        BooksTagsLink,
        #[sea_orm(has_one = "super::books_series_link::Entity")]
        BooksSeriesLink,
        #[sea_orm(has_one = "super::books_publishers_link::Entity")]
        BooksPublishersLink,
        #[sea_orm(has_one = "super::books_ratings_link::Entity")]
        BooksRatingsLink,
        #[sea_orm(has_many = "super::books_languages_link::Entity")]
        BooksLanguagesLink,
        #[sea_orm(has_many = "super::identifiers::Entity")]
        Identifiers,
        #[sea_orm(has_many = "super::data::Entity")]
        Data,
        #[sea_orm(has_one = "super::comments::Entity")]
        Comments,
        #[sea_orm(has_one = "super::metadata_dirtied::Entity")]
        MetadataDirtied,
    }

    impl Related<super::authors::Entity> for Entity {
        fn to() -> RelationDef {
            super::books_authors_link::Relation::Authors.def()
        }

        fn via() -> Option<RelationDef> {
            Some(super::books_authors_link::Relation::Books.def().rev())
        }
    }

    impl Related<super::tags::Entity> for Entity {
        fn to() -> RelationDef {
            super::books_tags_link::Relation::Tags.def()
        }

        fn via() -> Option<RelationDef> {
            Some(super::books_tags_link::Relation::Books.def().rev())
        }
    }

    impl Related<super::series::Entity> for Entity {
        fn to() -> RelationDef {
            super::books_series_link::Relation::Series.def()
        }

        fn via() -> Option<RelationDef> {
            Some(super::books_series_link::Relation::Books.def().rev())
        }
    }

    impl Related<super::publishers::Entity> for Entity {
        fn to() -> RelationDef {
            super::books_publishers_link::Relation::Publishers.def()
        }

        fn via() -> Option<RelationDef> {
            Some(super::books_publishers_link::Relation::Books.def().rev())
        }
    }

    impl Related<super::ratings::Entity> for Entity {
        fn to() -> RelationDef {
            super::books_ratings_link::Relation::Ratings.def()
        }

        fn via() -> Option<RelationDef> {
            Some(super::books_ratings_link::Relation::Books.def().rev())
        }
    }

    impl Related<super::languages::Entity> for Entity {
        fn to() -> RelationDef {
            super::books_languages_link::Relation::Languages.def()
        }

        fn via() -> Option<RelationDef> {
            Some(super::books_languages_link::Relation::Books.def().rev())
        }
    }

    impl Related<super::identifiers::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Identifiers.def()
        }
    }

    impl Related<super::data::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Data.def()
        }
    }

    impl Related<super::comments::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Comments.def()
        }
    }

    impl Related<super::metadata_dirtied::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::MetadataDirtied.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod authors {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "authors")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub name: String,
        pub sort: Option<String>,
        pub link: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(has_many = "super::books_authors_link::Entity")]
        BooksAuthorsLink,
    }

    impl Related<super::books::Entity> for Entity {
        fn to() -> RelationDef {
            super::books_authors_link::Relation::Books.def()
        }

        fn via() -> Option<RelationDef> {
            Some(super::books_authors_link::Relation::Authors.def().rev())
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod tags {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "tags")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub name: String,
        pub link: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(has_many = "super::books_tags_link::Entity")]
        BooksTagsLink,
    }

    impl Related<super::books::Entity> for Entity {
        fn to() -> RelationDef {
            super::books_tags_link::Relation::Books.def()
        }

        fn via() -> Option<RelationDef> {
            Some(super::books_tags_link::Relation::Tags.def().rev())
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod series {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "series")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub name: String,
        pub sort: Option<String>,
        pub link: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(has_many = "super::books_series_link::Entity")]
        BooksSeriesLink,
    }

    impl Related<super::books::Entity> for Entity {
        fn to() -> RelationDef {
            super::books_series_link::Relation::Books.def()
        }

        fn via() -> Option<RelationDef> {
            Some(super::books_series_link::Relation::Series.def().rev())
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod publishers {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "publishers")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub name: String,
        pub sort: Option<String>,
        pub link: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(has_many = "super::books_publishers_link::Entity")]
        BooksPublishersLink,
    }

    impl Related<super::books::Entity> for Entity {
        fn to() -> RelationDef {
            super::books_publishers_link::Relation::Books.def()
        }

        fn via() -> Option<RelationDef> {
            Some(super::books_publishers_link::Relation::Publishers.def().rev())
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod identifiers {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "identifiers")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub book: i64,
        #[sea_orm(column_name = "type")]
        pub id_type: String,
        pub val: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::books::Entity",
            from = "Column::Book",
            to = "super::books::Column::Id"
        )]
        Books,
    }

    impl Related<super::books::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Books.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod data {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "data")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub book: i64,
        pub format: String,
        pub uncompressed_size: i64,
        pub name: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::books::Entity",
            from = "Column::Book",
            to = "super::books::Column::Id"
        )]
        Books,
    }

    impl Related<super::books::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Books.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod comments {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "comments")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub book: i64,
        pub text: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::books::Entity",
            from = "Column::Book",
            to = "super::books::Column::Id"
        )]
        Books,
    }

    impl Related<super::books::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Books.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod preferences {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "preferences")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub key: String,
        pub val: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod metadata_dirtied {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "metadata_dirtied")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub book: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::books::Entity",
            from = "Column::Book",
            to = "super::books::Column::Id"
        )]
        Books,
    }

    impl Related<super::books::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Books.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod library_id {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "library_id")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub uuid: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod books_authors_link {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "books_authors_link")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub book: i64,
        pub author: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::books::Entity",
            from = "Column::Book",
            to = "super::books::Column::Id"
        )]
        Books,
        #[sea_orm(
            belongs_to = "super::authors::Entity",
            from = "Column::Author",
            to = "super::authors::Column::Id"
        )]
        Authors,
    }

    impl Related<super::books::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Books.def()
        }
    }

    impl Related<super::authors::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Authors.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod books_tags_link {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "books_tags_link")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub book: i64,
        pub tag: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::books::Entity",
            from = "Column::Book",
            to = "super::books::Column::Id"
        )]
        Books,
        #[sea_orm(
            belongs_to = "super::tags::Entity",
            from = "Column::Tag",
            to = "super::tags::Column::Id"
        )]
        Tags,
    }

    impl Related<super::books::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Books.def()
        }
    }

    impl Related<super::tags::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Tags.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod books_series_link {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "books_series_link")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub book: i64,
        pub series: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::books::Entity",
            from = "Column::Book",
            to = "super::books::Column::Id"
        )]
        Books,
        #[sea_orm(
            belongs_to = "super::series::Entity",
            from = "Column::Series",
            to = "super::series::Column::Id"
        )]
        Series,
    }

    impl Related<super::books::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Books.def()
        }
    }

    impl Related<super::series::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Series.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod books_publishers_link {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "books_publishers_link")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub book: i64,
        pub publisher: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::books::Entity",
            from = "Column::Book",
            to = "super::books::Column::Id"
        )]
        Books,
        #[sea_orm(
            belongs_to = "super::publishers::Entity",
            from = "Column::Publisher",
            to = "super::publishers::Column::Id"
        )]
        Publishers,
    }

    impl Related<super::books::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Books.def()
        }
    }

    impl Related<super::publishers::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Publishers.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod books_pages_link {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "books_pages_link")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub book: i64,
        pub pages: i64,
        pub algorithm: i64,
        pub format: String,
        pub format_size: i64,
        pub timestamp: Option<String>,
        pub needs_scan: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod sqlite_master {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "sqlite_master")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub name: String,
        #[sea_orm(column_name = "type")]
        pub kind: String,
        pub tbl_name: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod custom_columns {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "custom_columns")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub label: String,
        pub name: String,
        pub datatype: String,
        pub mark_for_delete: bool,
        pub editable: bool,
        pub display: String,
        pub is_multiple: bool,
        pub normalized: bool,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod ratings {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "ratings")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub rating: Option<i64>,
        pub link: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(has_many = "super::books_ratings_link::Entity")]
        BooksRatingsLink,
    }

    impl Related<super::books::Entity> for Entity {
        fn to() -> RelationDef {
            super::books_ratings_link::Relation::Books.def()
        }

        fn via() -> Option<RelationDef> {
            Some(super::books_ratings_link::Relation::Ratings.def().rev())
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod languages {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "languages")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub lang_code: String,
        pub link: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(has_many = "super::books_languages_link::Entity")]
        BooksLanguagesLink,
    }

    impl Related<super::books::Entity> for Entity {
        fn to() -> RelationDef {
            super::books_languages_link::Relation::Books.def()
        }

        fn via() -> Option<RelationDef> {
            Some(super::books_languages_link::Relation::Languages.def().rev())
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod books_ratings_link {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "books_ratings_link")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub book: i64,
        pub rating: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::books::Entity",
            from = "Column::Book",
            to = "super::books::Column::Id"
        )]
        Books,
        #[sea_orm(
            belongs_to = "super::ratings::Entity",
            from = "Column::Rating",
            to = "super::ratings::Column::Id"
        )]
        Ratings,
    }

    impl Related<super::books::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Books.def()
        }
    }

    impl Related<super::ratings::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Ratings.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod books_languages_link {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "books_languages_link")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub book: i64,
        pub lang_code: i64,
        pub item_order: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::books::Entity",
            from = "Column::Book",
            to = "super::books::Column::Id"
        )]
        Books,
        #[sea_orm(
            belongs_to = "super::languages::Entity",
            from = "Column::LangCode",
            to = "super::languages::Column::Id"
        )]
        Languages,
    }

    impl Related<super::books::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Books.def()
        }
    }

    impl Related<super::languages::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Languages.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}
