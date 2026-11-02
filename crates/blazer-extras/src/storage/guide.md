## Storage / NAS Connector (`storage_read`, `storage_write`)

Use the Storage connector to browse, search, read, stage, and manage files across the user's configured storage remotes (local/mounted NAS such as Aura/Samba/NFS, WebDAV servers such as Nextcloud/Synology/Copyparty, or `rclone` remotes such as Google Drive, OneDrive, Dropbox, S3, SFTP).

### Read-Only Workflow (`storage_read` — auto-approved)
1. **Discover remotes (`action="remotes"`)**: If you do not know which storage remotes exist, call `storage_read(action="remotes")` first. If only one default remote exists, you can omit `remote`.
2. **Browse or search (`action="list"` / `action="search"`)**:
   - `storage_read(action="list", path="/")` lists folders and files with sizes and dates.
   - `storage_read(action="search", query="esp32", path="/", content_query="...")` finds files by name/glob (and optionally searches inside text files on local/mounted remotes).
3. **Read text directly (`action="read"`)**:
   - For markdown, JSON, CSV, logs, or source files on the NAS/cloud, call `storage_read(action="read", path="...", offset=1, limit=200)` directly without copying them.
4. **Stage binary/PDF/image files into the session (`action="stage"`)**:
   - For PDFs (datasheets, invoices), images, archives, or large datasets, call `storage_read(action="stage", path="...")` to copy the file into the local session/workspace.
   - Staged images are automatically attached for vision; staged PDFs can be inspected with `ocr` or `render_pdf_pages`.

### Write & Management Workflow (`storage_write` — requires confirmation)
- **Save / upload (`action="save"`)**: Save a workspace file (`source_path`) or inline text (`content`) to `path` on the remote. By default `overwrite=false` protects existing files; pass `overwrite=true` only when intending to replace an existing file.
- **Organize (`action="mkdir"`, `"move"`, `"copy"`, `"delete"`)**:
  - `move` renames or relocates a file/folder (`path` -> `dest_path`).
  - `delete` removes a file or empty directory (`path`). Never set `recursive=true` unless the user explicitly asked to delete an entire folder tree.

