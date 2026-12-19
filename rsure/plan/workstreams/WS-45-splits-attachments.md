# WS-45: Transaction splits and attachments (with file storage)

| | |
|---|---|
| Wave | 5 (v2) |
| Hard deps | WS-11 (and WS-14 for the transfer guard, WS-13 for the pickers) |
| Owns | `crates/file-storage/`, `crates/feat-splits/`, `static/js/controllers/splits/`, `locales/splits/` |
| Touches (additive) | `crates/feat-entries/` (the transaction page sections, the split pill on the index, purging attachments with a deleted transaction), `crates/app/` and the workspace `Cargo.toml` (mounting the two new crates, the axum `multipart` feature) |

## Goal

Split one transaction into several parts that each carry their own category, merchant and tags, and attach receipts (images and PDFs) to a transaction. Both stay compatible with Sure: a Sure copy keeps its splits and its files, and Sure can read what RSure writes.

The file storage is built here once and is shared. WS-47 (account statements) reuses `file-storage` for its uploads.

## In scope

- **File storage (`file-storage`):**
  - Active Storage's Disk service, read and written through Sure's own tables (`active_storage_blobs`, `active_storage_attachments`, `active_storage_variant_records`): a blob row per file, its bytes at `<root>/<key[0..2]>/<key[2..4]>/<key>`, `service_name = 'local'`, an MD5 checksum in base64, the content type identified from the bytes where it can be.
  - The root is `RSURE_STORAGE_DIR`, else `<RSURE_DATA_DIR>/storage`. Point it at Sure's `storage` folder to keep an existing Sure copy's files.
  - Attach, list, open, purge one, purge everything of a record, and "files to delete after commit" so a database rollback never loses a file.
  - No S3, no variants (the thumbnail variant is declared by Sure but never rendered).
- **Attachments (`feat-splits`):**
  - `GET/POST/DELETE /transactions/:transaction_id/attachments[/:id]`, where the id is the *transaction's* id, as in Sure (`transaction_attachments_path(transaction)`).
  - The upload form and file list partial (`#transaction_attachments_<id>`), the `attachment-upload` Stimulus controller, the Turbo Stream answers (replace the section, append the flash to `#notification-tray`).
  - At most 10 files of at most 10 MB, JPEG, PNG, GIF, WebP or PDF. Same messages as Sure.
  - Purging the files when a transaction is deleted (single and bulk).
- **Splits:**
  - `GET /transactions/:transaction_id/split/new`, `POST/PATCH/DELETE /transactions/:transaction_id/split`, `GET .../split/edit`; the id is the entry's id.
  - `Entry#split!`, `split_once!`, `resplit!`, `unsplit!`, `unsplit_once!`, `destroy_unless_split_part_transferred!`, `Transaction#splittable?` and `Entry::SplitReferences`, as service functions under the same locks (transaction row, then entry row) and the same transfer guard.
  - The split and edit-split dialogs with the `split-transaction` Stimulus controller, using the taxonomy pickers.
  - On the transaction page: the split button, the parts list on a parent, the parent card on a child, hidden delete for a child, the attachments section.
  - On the transactions index: the "Split" pill on a parent.

## Out of scope

- `Entry::SplitParts` and the REST API (`api/v1/splits`): the API is v3. `Entry::SplitParts` has no caller in RSure.
- Rule-driven splits (`Rule::ActionExecutor::SplitTransaction`): WS-48 calls `feat_splits::service::split_once` with `lock_attributes: true`.
- Grouping split parts under their parent on the list (`entries/_split_group`, `show_split_grouped`) and Sure's full drawer with its cache keys: the Rust list is not Sure's row partial yet. The parent keeps its dimmed state (it is `excluded`) and the pill.
- Role checks (`require_account_permission!`, `Account#permission_for`): WS-43. Every signed-in member of the family may upload and delete.
- Moving attachments when a pending transaction merges into its posted version: pending duplicates are not ported.
- Statements and PDF text extraction: WS-47.
- Rails' signed blob URLs (`/rails/active_storage/...`): downloads are streamed from the attachment URL itself. The route stays `GET /transactions/:transaction_id/attachments/:id?disposition=inline|attachment`.

## Routes (same as Sure)

```
GET    /transactions/:transaction_id/split/new
POST   /transactions/:transaction_id/split
GET    /transactions/:transaction_id/split/edit
PATCH  /transactions/:transaction_id/split
DELETE /transactions/:transaction_id/split
POST   /transactions/:transaction_id/attachments
GET    /transactions/:transaction_id/attachments/:id
DELETE /transactions/:transaction_id/attachments/:id
```

Uploads are multipart forms. Turbo sends the CSRF token in the `X-CSRF-Token` header (the kernel does not read multipart bodies), so they work from the page.

## Contracts

- **Provides:** `file_storage::{Storage, StoredBlob, attach, purge, ...}` for WS-47; `feat_splits::service::{split_once, resplit, unsplit_once, destroy_unless_split_part_transferred}` for WS-48 and WS-11; `feat_splits::sections` for the transaction page.
- **Uses:** `kernel::sync::request_in`, `kernel::models`, `feat-taxonomy` pickers and lists, `feat-transfers` for the transfer guard, `ui` dialogs and forms.
- **Dependency order:** `feat-entries` depends on `feat-splits` and `file-storage`; `feat-splits` does not depend on `feat-entries`.

## Watch out for

- **Lock order.** `with_split_lock` takes `FOR UPDATE` on the transaction, then the entry; `refuse_while_split_part_transferred!` locks the parts' transfers (by id), then the parts. Keep the order so a concurrent transfer confirm cannot deadlock with an unsplit.
- **Sign.** The split form shows amounts as the user sees them (positive for money out); the controller multiplies by −1 before storing, like `s[:amount].to_d * -1`. The parts must sum to the parent's stored amount exactly.
- **Parent state.** `split!` sets `excluded = true` on the parent and marks it user modified. A parent that has children cannot be un-excluded.
- **Children** copy the parent's account, date, currency, `import_id`, `import_locked`, `kind` and `investment_activity_label`. A blank merchant falls back to the parent's merchant.
- **File safety.** Keys are random 28-character base-36 tokens, never user input; the stored filename is sanitised only for the download header. Files are written before the database commit and removed again when the commit fails; they are deleted after the commit when a purge commits.
- **Body size.** The upload route raises axum's body limit to fit 10 files of 10 MB.
- **Never unwrap** on request data. Percent-encode `Content-Disposition` file names.

## Done when

- [x] The routes above answer like Sure (status, redirect, flash, Turbo Stream bodies).
- [x] A split keeps the money: the parts sum to the parent, the parent is excluded, the sync is requested for the account, and unsplit restores it.
- [x] A transfer leg among the parts blocks edit, unsplit and delete of the split.
- [x] An attachment survives a restart and appears in Sure's `active_storage_*` tables; deleting a transaction removes its files.
- [ ] The listed tests are ported and pass. Not yet ported: `entry_unsplit_concurrency_test.rb` and `split_references_test.rb`; the file-storage crate and the feat-entries delete changes have no dedicated tests yet.
- [ ] Both pages are compared side by side with Sure in a browser on a copy of real data. Not done in this PR: it needs a Sure database and a browser.

## Sure source map

**Port (Ruby / ERB):**
- `app/controllers/`: splits_controller.rb, transaction_attachments_controller.rb
- `app/models/`: entry.rb (the split section, `with_split_lock`, `refuse_while_split_part_transferred!`), entry/split_references.rb, transaction/splittable.rb, transaction.rb (attachment limits and validation)
- `app/views/splits/`: new.html.erb, edit.html.erb, _row.html.erb
- `app/views/transactions/`: _attachments.html.erb, _split_parent_row.html.erb (the pill), show.html.erb (the split and attachments sections)
- `app/views/transaction_attachments/`: create.turbo_stream.erb, destroy.turbo_stream.erb

**Copy as-is:** `app/javascript/controllers/`: split_transaction_controller.js, attachment_upload_controller.js

**Tests to port (behaviour oracle):**
- `test/controllers/`: splits_controller_test.rb, transaction_attachments_controller_test.rb
- `test/models/`: entry_split_test.rb, entry_unsplit_concurrency_test.rb, transaction_attachment_validation_test.rb
- `test/models/entry/`: split_references_test.rb

**Translations:** `config/locales/views/splits/` (all languages); the `transactions.attachments.*` keys are already in `locales/transactions/`.

## Skipped tests

- `entry/split_parts_test.rb`: `Entry::SplitParts` serves the API and the assistant only.
- `entry_split_test`: the tests that exercise only ActiveRecord callbacks (`individual child deletion is blocked`, `split parent cannot be un-excluded`) are ported against the service functions that enforce the same rule; `excluded split children are excluded from balance calculations` is a balance-engine test covered by WS-12's fixtures with split children.
- `splits_controller_test` "only family members can access splits" and the permission cases: roles are WS-43.
