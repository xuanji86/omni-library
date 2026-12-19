# Creating and importing a catalog

[简体中文](README.md) · English · [Download the catalog kit](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-Catalog-Kit.zip)

Drag EPUBs or PDFs into the library to read them. Use an `.omnicatalog` package to share a curated list of titles and covers.

| File | Where to import | Result |
| --- | --- | --- |
| `.omnicatalog` or compatible `.stcatalog` | Manage Books → Catalog | Replaces the active public catalog |
| EPUB or PDF | Import Books or drag into the main window | Copies a book into the selected library |
| `.omnisources` or compatible source JSON | Manage Books → Download Sources → Import | Replaces the source list. Imported sources start disabled |

## 1 · Try the sample

1. Download and extract **Omni-Library-Catalog-Kit.zip**. No Python installation is needed to import the example.
2. Check whether you are using the local or server library. Changes on the server affect all connected devices.
3. Click **Import Catalog** in an empty library, or choose **Manage Books → Catalog → Choose catalog**. Select **sample.omnicatalog**, not the outer ZIP or CSV.
4. Confirm and search for “山河手记” and “Islands at Dawn”. The sample contains two fictional titles and no downloadable editions.
5. Open the same panel and choose **Revert catalog** to return to the previous catalog.

> [!IMPORTANT]
> Import switches the active public catalog. It does not merge catalogs. Only one previous version is kept for rollback. Export your current catalog before experimenting. Do not delete books or empty Library Trash to force an import.

## 2 · Create a catalog from a spreadsheet

Keep `make_catalog.py` beside the original `blank.omnicatalog`. The offline tool needs Python 3.9 or later, with no additional packages. It does not require an account or running server.

Edit a copy of `books.csv` in a spreadsheet or text editor. Save it as comma-separated UTF-8 CSV, keeping all eight columns and the header.

```csv
id,title,author,series,language,year,category,cover
101,山河手记,江雨,远行笔记,chi,2025,随笔,
102,Islands at Dawn,Lin Vale,远行笔记,eng,2026,随笔,
```

| Column | Value |
| --- | --- |
| `id` | Unique integer from 1 to 899999. Keep IDs stable between editions of a catalog |
| `title` | Required. Keep titles stable for linked books. Quote titles containing commas |
| `author`, `series` | Optional. Use consistent spelling to group titles |
| `language` | Required. Use `eng` for English, `chi` for Chinese, `both` for bilingual, `jpn` for Japanese, `fre` for French, `ger` for German or `spa` for Spanish |
| `year`, `category` | Four-digit year or blank. Category defaults to 小说 (novel) |
| `cover` | Optional. Put an image beside the CSV and enter its ID-based filename, such as `101.jpg`, `101.png` or `101.webp`. Limit each image to 20 MiB |

Open a terminal in the extracted folder. Substitute your actual CSV filename and quote paths containing spaces.

macOS and Linux

```sh
python3 make_catalog.py books.csv library.omnicatalog
```

Windows PowerShell

```powershell
py -3 .\make_catalog.py .\books.csv .\library.omnicatalog
```

Import `library.omnicatalog` using the steps above. Verify the count, series and artwork. Choose a new output filename for each revision because the tool refuses to overwrite existing files.

The tool reads only the CSV, the supplied empty template and the covers named in the CSV. Keep the source files for future edits. Review metadata, including embedded image metadata, and check distribution rights before sharing the resulting package.

## 3 · Export an existing public catalog

Choose **Manage Books → Catalog → Export catalog**. Save to a new filename. A browser downloads the package to your device.

The export contains the original public catalog and its bundled covers. Locally created entries, edits, personal covers, book files, sources and personal records are excluded. A library of manually imported titles may still have an empty public catalog. To back up personal data, quit the app or stop the service and copy the entire data directory.

## Troubleshooting

- **Incompatible library**　Match IDs, titles and languages for existing editions, including those in Library Trash. Correct the spreadsheet and rebuild.
- **Incomplete package**　Do not rename a regular ZIP, edit or recompress the contents. Omni validates the manifest, hashes and SQLite data. Keep uncompressed packages below 2 GiB.
- **No downloads**　Sources are managed separately. Back up existing sources before importing a trusted list. The sample has no file index, so adding a source alone will not provide book files.
