# Provider coverage
All providers below are planned, not supported today. Directions and capabilities must be validated individually.
| Phase | Provider | Integration |
|---|---|---|
| 0.2 | Local/external drives, OS-mounted NAS | Filesystem |
| 0.3 | Google Drive | REST OAuth read-only first; Office/PDF exports |
| 0.3 | iCloud Drive macOS | OS-managed sync folder, remote status may be unknown |
| 0.5 | Shared drives, Google Takeout | Official API/export import |
| 0.6 | OneDrive personal/business, SharePoint | Graph delegated OAuth |
| 0.6 | Dropbox | Scoped API OAuth |
| 0.7 | Box | Official API |
| 0.7 research | iCloud Windows | Official sync client only |
| 0.8 | AWS S3, R2, B2, Wasabi, DigitalOcean Spaces, MinIO, IBM COS, Oracle Object Storage | S3 or compatible APIs, each tested separately |
| 0.8 | Google Cloud Storage, Azure Blob | Official APIs, scoped identity |
| 0.9 | WebDAV, Nextcloud, ownCloud | TLS and supported auth |
| 0.9 | SFTP, SMB, NFS | Verified SSH host keys or OS mounts |
| 1.x research | Proton Drive, MEGA, pCloud, Sync.com, Tresorit, Internxt, Koofr, Icedrive, IDrive, Jottacloud, Yandex Disk, Baidu Netdisk, TeraBox, Zoho WorkDrive, Egnyte, HiDrive, kDrive, Filen | Official APIs/SDKs or authorized OS sync only; E2EE and terms review |
| 2.x research | Google Photos, iCloud Photos, Amazon Photos | Separate library APIs/exports |
| Blocked | iCloud Linux, undocumented APIs | No scraping or policy bypass |

For each adapter document directions, scopes, limits, quotas, integrity, resumability, remote confirmation, export/metadata losses, cost and account restrictions. No claim of universal compatibility.
