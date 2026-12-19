# WS-13: Categories, tags and merchants

| | |
|---|---|
| Wave | 1 |
| Hard deps | WS-00, WS-01 |
| Owns | `crates/feat-taxonomy/`, `static/js/controllers/taxonomy/`, `locales/categories/`, `locales/tags/`, `locales/merchants/`, `locales/family_merchants/` |

## Goal

Manage the labels transactions are organised by, and provide the pickers every form uses.

## In scope

- **Categories:**
  - index with parent and subcategory groups, plus `new`/`create`/`edit`/`update`/`destroy`
  - color and Lucide icon (IconPicker)
  - `deletions` (delete with "move transactions to …"), `merge`/`perform_merge`
  - `bootstrap`: create the default set, translated
  - `toggle_lock` (`families.categories_locked`), `destroy_all`
  - category dropdown endpoints (`category/dropdowns`), and badges, including the mobile variants
- **Tags:** index, `new`/`create`/`edit`/`update`/`destroy`, `deletions` with replacement, tag dropdowns, tag badges and summary tooltip.
- **Merchants:**
  - family merchants: index, `new`/`create`/`edit`/`update`/`destroy`, `merge`/`perform_merge`
  - `merchants#show` (the merchant's transactions) with `clear_filter`
- **Pickers for other workstreams:** the DS components `CategorySelect`, `TagSelect`, `MerchantSelect` and `IconPicker`, with their Stimulus controllers (`category_select`, `category_badge_select`, `category_quick_create`, `tag_select`, `merchant_select`, `color_icon_picker`, `utils/category_create.js`). They are built on WS-01's combobox macro.

## Out of scope

- Merchant enhancement and auto-detection (`family_merchants#enhance`): AI
- Provider merchants, merchant logos fetched from the internet
- Rules

## Routes (same as Sure)

```
/categories        index, new, create, edit, update, destroy
                   + /categories/:id/deletions/new, POST /categories/:id/deletions
                   + GET merge, POST perform_merge, POST bootstrap, PATCH toggle_lock, DELETE destroy_all
/category/dropdowns            (see Sure routes: namespace :category)
/tags              index, new, create, edit, update, destroy + /tags/:id/deletions
/tag/dropdowns
/merchants/:id     show, DELETE clear_filter
/family_merchants  index, new, create, edit, update, destroy + GET merge, POST perform_merge
```

## Contracts

- **Provides:** the four picker components, as public askama components in your crate that other feature crates may use; and `category_tree(family)` for WS-15 and WS-22.
- **Uses:** `kernel::models`.

## Watch out for

- Deleting a category with transactions must reassign or clear them, and budgets reference categories (`budget_categories`). Port the deletion tests.
- **Subcategory depth** is one level in Sure. Keep it.
- **Default categories:** names come from the locale files. Keep the keys.

## Done when

- [ ] Every page matches Sure; you can create, merge and delete categories, tags and merchants, and transactions are reassigned correctly.
- [ ] The pickers work inside a plain test form, including "create category" from the picker.
- [ ] The listed tests are ported and pass.

## Sure source map

<!-- SOURCE-MAP:START -->
_Generated from Sure `main` on 2026-12-07. Sizes are estimates (bytes ÷ 42)._

**Size:** about 2,989 lines of Ruby/ERB to port (57 files), 7 JS/CSS/asset files to copy (52 KB), 18 test files to port (about 1,716 lines).

### Port (Ruby / ERB)
- `app/controllers/`: categories_controller.rb, family_merchants_controller.rb, merchants_controller.rb, tags_controller.rb
- `app/controllers/category/`: deletions_controller.rb, dropdowns_controller.rb
- `app/controllers/tag/`: deletions_controller.rb, dropdowns_controller.rb
- `app/helpers/`: categories_helper.rb
- `app/models/`: category.rb, family_merchant.rb, family_merchant_association.rb, merchant.rb, tag.rb, tagging.rb
- `app/models/category/`: merger.rb, search.rb
- `app/models/merchant/`: merger.rb
- `app/views/DS/category_select/`: _option.html.erb
- `app/views/DS/merchant_select/`: _option.html.erb
- `app/views/DS/tag_select/`: _option.html.erb
- `app/views/categories/`: _badge.html.erb, _badge_mobile.html.erb, _category.html.erb, _category_list_group.html.erb, _category_name_mobile.html.erb, _color_avatar.html.erb, _form.html.erb, _menu.html.erb, edit.html.erb, index.html.erb, locked.html.erb, merge.html.erb, new.html.erb
- `app/views/category/deletions/`: new.html.erb
- `app/views/category/dropdowns/`: _row.html.erb, show.html.erb
- `app/views/family_merchants/`: _family_merchant.html.erb, _form.html.erb, edit.html.erb, index.html.erb, merge.html.erb, new.html.erb
- `app/views/merchants/`: show.html.erb
- `app/views/tag/deletions/`: new.html.erb
- `app/views/tag/dropdowns/`: _row.html.erb, show.html.erb
- `app/views/tags/`: _badge.html.erb, _form.html.erb, _initial.html.erb, _menu.html.erb, _summary.html.erb, _summary_tooltip.html.erb, _tag.html.erb, edit.html.erb, index.html.erb, new.html.erb

### Copy as-is (Stimulus, CSS, assets)
- `app/javascript/controllers/`: category_badge_select_controller.js, category_quick_create_controller.js, category_select_controller.js, color_icon_picker_controller.js, merchant_select_controller.js, tag_select_controller.js
- `app/javascript/utils/`: category_create.js

### Tests to port (behaviour oracle)
- `test/controllers/`: categories_controller_test.rb, merchants_controller_test.rb, tags_controller_test.rb
- `test/controllers/category/`: deletions_controller_test.rb, dropdowns_controller_test.rb
- `test/controllers/tag/`: deletions_controller_test.rb, dropdowns_controller_test.rb
- `test/models/`: category_test.rb, merchant_test.rb, tag_test.rb, tagging_test.rb
- `test/models/category/`: cache_invalidation_concurrency_test.rb, group_test.rb, merger_test.rb, search_test.rb
- `test/models/family/`: category_cache_version_test.rb
- `test/models/merchant/`: merger_test.rb
- `test/views/categories/`: category_list_group_view_test.rb

### Translations
- `config/locales/views/categories/` (all languages)
- `config/locales/views/category/deletions/` (all languages)
- `config/locales/views/category/dropdowns/` (all languages)
- `config/locales/views/merchants/` (all languages)
- `config/locales/views/tag/deletions/` (all languages)
- `config/locales/views/tag/dropdowns/` (all languages)
- `config/locales/views/tags/` (all languages)
<!-- SOURCE-MAP:END -->

## Verification (2026-12-19)

Checked against `main` at `8e3cfe8a` by reading the code and running the crate's tests on PostgreSQL 19. Boxes above are ticked only where the item holds. Items that need a real Sure database, the Rails reference app or a browser are left open.

- No test submits a picker inside a plain form; Stimulus behaviour needs a browser.
- `utils/category_create` is imported by the quick-create controller but `static/js/utils/` has no such file; check the importmap.
- No counterpart for `cache_invalidation_concurrency_test`; 11 tests ignored (9 role/sharing, merge settings layout, merge failure).
- Settings nav is missing, so the merge page is not tested in the settings layout.
- There is no `locales/family_merchants/`; its keys sit in `locales/merchants/`. The dropdown route is `/category/dropdown`.
