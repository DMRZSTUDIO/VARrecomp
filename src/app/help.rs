//! Compiled-in manual. External pages only open on an explicit click.
use super::{i18n::Language, theme};
use crate::platform::{ProjectLink, VAM_PATCH_NOTES};
mod about;
use eframe::egui::{self, RichText};

// Stable section IDs keep expansion/scroll state independent of the language.
const SECTIONS: &[(&str, &str, &str, &str, &str)] = &[
    (
        "overview",
        "What VARrecomp does",
        "프로그램 개요",
        "A VAR is a package of files for Virt-A-Mate (VaM). When VaM reads a file compressed inside the package, it first has to undo that extra compression.\n\nVARrecomp removes this extra step by repacking the same files without ZIP compression. Images and audio keep their original quality. Files that were already compressed as images or audio stay that way. No extra folder of unpacked files is created.\n\nThe VAR may take up more disk space. Loading may improve, depending on your packages, storage, processor, cache and scene. This does not raise the frame rate. Packages already stored without ZIP compression are skipped without rewriting or creating a new backup.",
        "VAR 파일은 Virt-A-Mate(VaM)에서 사용하는 여러 파일을 하나로 묶은 패키지입니다. 패키지 안에서 파일이 한 번 더 압축되어 있으면 VaM은 그 압축을 풀어야 내용을 읽을 수 있습니다.\n\nVARrecomp의 ‘재압축’은 이 추가 압축을 풀고, 같은 파일을 다시 압축하지 않은 채 하나의 VAR 파일로 묶는 작업입니다. 이미지나 음원의 형식과 품질은 그대로이며, 풀어낸 파일을 별도 폴더에 남기지 않습니다.\n\nVAR 용량은 커질 수 있습니다. 로딩 시간은 줄어들 수 있지만 원래 압축 상태, 저장장치, CPU, 캐시와 장면에 따라 다릅니다. 프레임 속도(FPS)를 높이는 기능은 아닙니다. 내부 파일이 모두 무압축이면 해당 VAR 파일을 다시 쓰거나 새로 백업하지 않고 건너뜁니다.",
    ),
    (
        "background",
        "VaM compression background",
        "VaM의 압축 방식 변경",
        "The official VaM 1.20.0.4 release notes say that already-compressed formats such as JPG, PNG, MP3 and assetbundles are stored without additional compression for faster loading. This was a selective change, not a statement that every entry in every VAR became uncompressed.\n\nVARrecomp instead rebuilds all supported entries without additional ZIP compression (the ZIP method called STORED). Inspect the actual package rather than guessing from its date or VaM version. Texture caching and the other performance improvements in those release notes are separate; their speedup figures are not a promise for this tool.",
        "VaM 공식 1.20.0.4 변경 기록에는 JPG·PNG·MP3·assetbundle 등 이미 압축된 형식을 로딩 개선을 위해 추가 압축 없이 저장하도록 바꾸었다고 나옵니다. 일부 형식에 대한 변경이며, 모든 VAR의 모든 항목이 무압축으로 바뀌었다는 뜻은 아닙니다.\n\nVARrecomp는 지원하는 모든 내부 파일을 ZIP 무압축 저장 방식(STORED)으로 다시 묶습니다. 패키지의 날짜나 VaM 버전만으로는 압축 여부를 알 수 없습니다. ‘선택 항목 계산’으로 확인하세요. 텍스처 캐시 등 같은 변경 기록에 소개된 다른 기능의 속도 향상 수치는 VARrecomp의 효과를 나타내지 않습니다.",
    ),
    (
        "expectations",
        "Loading speed and disk usage",
        "로딩 속도와 디스크 사용량",
        "VaM may load a package faster when it has less to decompress. Results vary with the package, drive and cache. VARs already stored without ZIP compression are skipped.\n\nExample: repacking a 100 MB VAR to 112 MB needs 112 MB of free space for the new file. The first backup moves the original without copying it. After replacement, disk use increases by 112 MB if you created a new backup, or by 12 MB if you skipped backup creation or already had a backup.",
        "VaM이 압축을 풀 일이 줄어들면 로딩이 빨라질 수 있습니다. 체감 속도는 패키지 구성과 저장장치, 캐시 상태에 따라 다릅니다. 이미 무압축인 패키지는 건너뜁니다.\n\n예를 들어 100 MB VAR을 112 MB로 재압축하면 새 파일을 쓸 공간 112 MB가 필요합니다. 첫 백업은 원본을 복사하지 않고 이동하므로 별도 공간을 차지하지 않습니다. 작업 후 디스크 사용량은 새로 백업하면 112 MB, 기존 백업이 있거나 백업 생성을 끄면 12 MB 늘어납니다.",
    ),
    (
        "workflow",
        "Getting started",
        "사용 순서",
        "Choose VAR folder…|Select or drop the folder containing your .var files, usually VaM’s AddonPackages. Subfolders are not scanned.\nSelect packages|Tick rows. Use Ctrl+F to search or the header checkbox to select visible files.\nCalculate selected|Results stay checked at the top. Review sizes and times. Hover over the disk bar for peak space.\nCheck options|Keep Create backup and Preserve modified date on. Read-only files are skipped by default.\nRepack selected|Close VaM and check your selection first. This starts immediately. Uncompressed VARs are skipped.\nReview results|Check the counts and elapsed time. Open Issues if any files need attention.",
        "VAR 폴더 선택…|.var 파일이 있는 폴더(보통 VaM의 AddonPackages)를 선택하거나 끌어 놓으세요. 하위 폴더는 검색하지 않습니다.\n파일 선택|행을 체크하세요. Ctrl+F로 검색하거나 맨 위 체크박스로 표시된 파일을 모두 선택할 수 있습니다.\n선택 항목 계산|맨 위에 모인 체크 항목의 예상 크기와 시간을 확인하세요. 용량 막대에 마우스를 올리면 최대 필요 공간이 표시됩니다.\n옵션 확인|‘백업 생성’과 ‘수정 날짜 유지’를 켜 두는 것을 권장합니다. 기본 설정에서는 읽기 전용 파일을 건너뜁니다.\n선택 항목 재압축|VaM을 종료하고 대상을 확인한 뒤 누르세요. 즉시 시작하며, 이미 무압축인 VAR은 건너뜁니다.\n결과 확인|처리 개수와 걸린 시간을 확인하세요. 문제가 있으면 ‘문제 보기’에서 원인을 확인하세요.",
    ),
    (
        "optional",
        "Only if needed · Backup / Restore",
        "필요할 때만 · 백업·복구",
        "Restore selected…|Confirm to move each .var.bak back to its VAR location. It replaces any existing VAR. No .bak remains.\nDelete permanently|The red button deletes selected backups, even read-only ones. No confirmation or Recycle Bin.",
        "선택 항목 복구…|.var.bak 파일을 선택하고 확인하면 원래 위치로 이동합니다. 기존 VAR은 덮어쓰고 .bak은 남지 않습니다.\n백업 영구 삭제|빨간 버튼을 누르면 선택한 백업은 읽기 전용이어도 즉시 삭제됩니다. 다시 묻지 않으며 휴지통을 거치지 않습니다.",
    ),
    (
        "preferences",
        "Settings",
        "환경설정",
        concat!(
            "Open Settings using the gear next to A / 가 at the top right. Changes are saved automatically.\n\n",
            "Theme: VARrecomp Original (default), DMRZ Classic, DMRZ Modern or DMRZ Premium. The theme changes immediately.\n",
            "Language: choose English (default) or Korean here or with A / 가.\n",
            "Show work animation: on by default. Hide the factory animation without hiding progress or time estimates.\n",
            "Reopen last folder: on by default. Turn it off to start without loading a folder next time. VARrecomp still checks for interrupted file moves.\n\n",
            "Restore defaults resets only these four preferences. Repack options, selections, calculations and history are kept.\n\n",
            "Create / update desktop shortcut points to the running EXE. Delete local data is a separate action: it clears saved settings and records after confirmation and closes the app. VAR files and backups are kept."
        ),
        concat!(
            "오른쪽 위 A / 가 옆의 톱니바퀴를 누르면 환경설정이 열립니다. 변경 사항은 자동으로 저장됩니다.\n\n",
            "테마: VARrecomp Original(기본값), DMRZ Classic, DMRZ Modern, DMRZ Premium 중 하나를 선택하면 바로 적용됩니다.\n",
            "언어: 환경설정이나 상단 A / 가에서 영어(기본값)와 한국어를 전환합니다.\n",
            "작업 애니메이션 표시: 기본값은 켜짐입니다. 꺼도 진행률과 예상 시간은 표시됩니다.\n",
            "마지막 폴더 자동 열기: 기본값은 켜짐입니다. 끄면 다음 실행부터 폴더를 자동으로 읽지 않습니다. 중단된 파일 이동은 계속 확인하고 필요한 경우 복구를 시도합니다.\n\n",
            "‘환경설정 기본값 복원’은 위 네 가지 설정만 초기화합니다. 재압축 옵션, 선택 항목, 계산 결과와 활동 기록은 유지합니다.\n\n",
            "‘바탕화면 바로가기 만들기·갱신’은 현재 실행 중인 EXE를 연결합니다. ‘로컬 데이터 삭제’는 확인 후 설정과 기록을 지우고 앱을 종료합니다. VAR 파일과 백업은 그대로 남습니다."
        ),
    ),
    (
        "selection",
        "Selection, search and shortcuts",
        "선택·검색·단축키",
        "Choose VAR folder… opens the Windows folder picker. Choose the folder containing your .var files, not VARrecomp Backups. You can also drop the folder onto the app. The path and file count appear as it loads. Use Open folder or Copy path beside a path. Right-click a backup for its location.\n\nClick the refresh icon to the left of Selection or press F5 to reload the current list. On Files this rereads the VAR folder. On Backup / Restore it rereads only the backups.\n\nThe two lists keep separate selections. Click a filename to select only that row, Ctrl-click to toggle, or Shift-click to select a range. Checkboxes toggle individual rows. The header checkbox acts on visible, eligible rows only. A dash means some are checked. Use Selection to invert visible checks. In the VAR list you can also select calculated repack targets, uncalculated files or failures.\n\nCtrl+F searches the current list; Esc clears the search. On Files, you can paste a .var.bak filename to find the matching .var file. If nothing matches, clear the search to see the list again. With the list focused, Ctrl+A selects all visible rows. Filtering does not uncheck hidden items. If any checked rows are hidden, batch actions are disabled. Clear the search to see all targets or use Selection → Clear hidden selection to exclude them.",
        "‘VAR 폴더 선택…’에서 VARrecomp Backups가 아닌 .var 파일이 들어 있는 폴더를 선택하세요. 창에 폴더 하나를 끌어 놓아도 됩니다. 읽는 동안 경로와 확인한 개수가 표시됩니다. 경로 옆에서 ‘폴더 열기’나 ‘경로 복사’를 사용할 수 있습니다. 백업의 실제 위치는 우클릭으로 확인하세요.\n\n‘선택’ 왼쪽의 새로 고침 아이콘을 누르거나 F5를 누르면 현재 목록을 다시 읽습니다. ‘파일 목록’에서는 VAR 폴더를, ‘백업·복구’에서는 백업 목록만 다시 읽습니다.\n\n파일과 백업은 따로 선택합니다. 파일명을 클릭하면 한 개만 선택합니다. 체크박스나 Ctrl+클릭은 개별 선택·해제, Shift+클릭은 범위 선택입니다. 맨 위 체크박스는 표시된 항목 중 선택 가능한 행에만 적용합니다. 가로줄은 일부만 선택했다는 뜻입니다. ‘선택’ 메뉴에서 표시된 행의 선택을 반전할 수 있습니다. VAR 목록에서는 계산된 재압축 대상, 미계산 항목 또는 실패 항목만 고를 수도 있습니다.\n\nCtrl+F로 현재 목록을 검색하고 Esc로 검색을 해제합니다. ‘파일 목록’에서는 .var.bak 파일명을 붙여 넣어 해당 .var 파일을 찾을 수 있습니다. 검색 결과가 없으면 검색어를 지워 보세요. 목록에서 Ctrl+A를 누르면 표시된 항목을 모두 선택합니다. 검색으로 숨겨진 행의 선택도 유지됩니다. 선택한 항목 중 하나라도 보이지 않으면 일괄 작업을 시작할 수 없습니다. 검색을 지워 전체 대상을 확인하거나 ‘선택 → 숨겨진 선택 해제’로 보이지 않는 항목을 제외하세요.",
    ),
    (
        "access",
        "When work cannot start or a file is unavailable",
        "작업이 시작되지 않거나 파일을 사용할 수 없을 때",
        "You can browse and calculate while VaM is open. Repacking, restoring and deleting backups are blocked if VaM is running or its status cannot be checked. Close VaM first. Check again starts the requested operation as soon as checks pass. For deletion, Recheck and delete permanently deletes the selected backups if checks pass.\n\nOpening a folder does not test every VAR for locks. Close other tools that may be updating packages. A file may be in use, inaccessible, changed or damaged even if the list shows no warning. During repacking, a problem with one file generally leaves other files to continue. Low disk space or VaM starting can stop the entire job. Review Issues and Recent activity before trying again. Check the file and permissions, then refresh the list. Completed changes are not rolled back.",
        "VaM 실행 중에도 조회와 계산은 가능합니다. VaM이 실행 중이거나 실행 여부를 확인할 수 없으면 재압축·복구·백업 영구 삭제를 차단합니다. 먼저 VaM을 종료하세요. ‘다시 확인’을 누르면 검사 통과 즉시 요청한 작업을 시작합니다. ‘재검사 후 영구 삭제’는 통과 즉시 선택한 백업을 삭제합니다.\n\n폴더를 열 때 모든 VAR의 사용 여부를 미리 검사하지 않습니다. 패키지를 변경하는 다른 도구도 종료하세요. 목록에 경고가 없어도 사용 중인 파일, 접근할 수 없는 파일, 변경되거나 손상된 파일이 있을 수 있습니다. 재압축 중 한 파일을 교체하지 못해도 대개 나머지 파일은 계속 처리합니다. 공간 부족이나 VaM 실행은 작업 전체를 중단시킬 수 있습니다. 먼저 ‘문제 보기’와 ‘최근 활동’에서 원인을 확인하세요. 파일 상태와 권한을 점검하고 새로 고친 후 다시 시도하세요. 이미 완료한 작업은 되돌리지 않습니다.",
    ),
    (
        "timing",
        "Estimated times and progress",
        "예상 시간과 진행 표시",
        "When you select files, Est. calculation uses the file count and time per file. Est. repack starts with current sizes. After calculation, only the repack estimate remains. It accounts for expected output sizes, verification and known skips. Moving an original does not require a second copy.\n\nDuring repacking, Estimated time remaining updates once a second. It starts with past performance when available, then blends the average speed for this job with the last 30 seconds. It may rise if processing slows down. The time shown at completion is actual elapsed time.\n\nThe active button shows a spinner. During repacking, the optional 16 px factory animation shows overall progress, not individual file results. The line on the left (up to five boxes) shrinks as work finishes. See the counts and Recent activity for exact results.\n\nThe estimate affects only how long the factory runs and how often the scene repeats. Boxes enter, pop out, flex and dash at a fixed pace. The job can finish before the animation ends.",
        "파일을 선택하면 ‘계산 예상’은 선택 개수와 파일당 처리 시간으로, ‘재압축 예상’은 현재 크기로 추정합니다. 계산이 끝나면 예상 출력 크기, 검증, 건너뛸 파일을 반영한 재압축 예상 시간만 표시합니다. 백업은 이동 방식이므로 별도 복사 시간은 더하지 않습니다.\n\n재압축 중에는 ‘예상 남은 시간’을 1초마다 갱신합니다. 처음에는 이 PC의 이전 처리 기록이 있으면 참고하고, 이후에는 이번 작업의 평균 속도와 최근 30초의 속도를 함께 반영합니다. 처리가 느려지면 예상 시간은 늘어날 수 있습니다. 완료 후에는 실제로 걸린 시간을 표시합니다.\n\n작업 중인 버튼에는 회전 표시가 나타납니다. 환경설정의 ‘작업 애니메이션 표시’가 켜져 있으면 재압축 중에 16px 공장 애니메이션도 나타납니다. 이 애니메이션은 개별 파일의 처리 결과가 아니라 전체 진행 상황을 보여 줍니다. 왼쪽에 줄을 선 박스는 최대 5개로, 남은 작업 비율에 따라 줄어듭니다. 정확한 결과는 처리 개수와 ‘최근 활동’에서 확인하세요.\n\n예상 남은 시간에 따라 공장 가동 시간과 반복 횟수만 달라집니다. 박스가 공장에 들어가고, 출구에서 튀어나와 포즈를 취한 뒤 날아가는 속도는 일정합니다. 애니메이션이 끝나기 전에 작업이 완료될 수 있습니다.",
    ),
    (
        "sorting",
        "Sorting, calculation and restore results",
        "목록 정렬과 계산·복구 결과",
        "Click a filename, size or date header to sort. Click again to reverse the order. Sorting keeps your checks and scrolls to the top.\n\nOn Files, left-click State or Backup to cycle through the groups shown first. On Backup / Restore, use VAR present. Right-click a header to choose the first group or restore the default order (filename A–Z). A check mark identifies the current priority. Counts reflect the current view. Groups with no matches are disabled. Sorting hides no rows.\n\nRows stay in place during calculation. When it finishes, only files successfully calculated in this run move to the top and stay checked, including uncompressed files. Your search and Show restored files view stay in effect.\n\nAfter a restore, only files successfully restored in this batch move to the top. They are not automatically checked. Your sort order still applies within each group.\n\nChanging individual checks does not move rows. The next calculation or restore replaces the temporary group. Clear all checks, sort again, switch folders or restart the app to end the grouping.",
        "파일명·크기·날짜 열 제목을 클릭하면 정렬하고, 다시 클릭하면 순서를 뒤집습니다. 정렬해도 체크는 유지되며 목록 맨 위로 이동합니다.\n\n‘파일 목록’의 ‘상태’·‘백업’이나 ‘백업·복구’의 ‘VAR 파일 유무’ 열 제목을 좌클릭하면 맨 앞에 올 분류가 차례로 바뀝니다. 우클릭하면 원하는 분류를 선택하거나 기본 정렬(파일명 오름차순)로 돌아갈 수 있습니다. 현재 우선 분류에는 체크 표시가 붙습니다. 개수는 현재 표시된 목록 기준이며 0개인 분류는 선택할 수 없습니다. 다른 분류의 파일은 숨기지 않습니다.\n\n계산 중에는 행이 움직이지 않습니다. 완료되면 무압축 파일을 포함해 이번에 계산에 성공한 항목만 체크된 채 맨 위에 모입니다. 검색 조건과 ‘복구한 파일 보기’ 범위는 유지됩니다.\n\n복구가 끝나면 이번에 복구에 성공한 항목만 맨 위에 모이며 자동으로 체크하지 않습니다. 각 그룹 안에서는 기존 정렬 순서를 유지합니다.\n\n개별 체크를 바꿔도 행 위치는 그대로입니다. 다음 계산이나 복구가 끝나면 새 결과가 대신 표시됩니다. 체크를 모두 해제하거나 다시 정렬할 때, 다른 폴더를 열거나 앱을 다시 시작할 때는 임시 배치가 해제됩니다.",
    ),
    (
        "columns",
        "Sizes and disk space",
        "계산값과 여유 공간",
        "After calculation, current → estimated size refers to the selected VARs, including ZIP headers. Change is a size difference, not a speed measurement. A dash indicates missing data. KB, MB, GB and larger units use steps of 1,024.\n\nThe bar shows used and free space, with estimated growth (including new backups) in orange or a decrease in green. The colors for used and free space depend on your theme. Small changes have a minimum visible width. Hover to see current free space and the peak space needed for temporary files. Red warns of a shortfall even when the final files would fit. For multiple VARs, this peak includes space still in use after earlier replacements. Free space is checked again before repacking.",
        "계산 후에는 선택한 VAR의 현재 크기 → 예상 크기를 표시합니다. 예상 크기에는 ZIP 헤더도 포함합니다. 증감률은 용량 차이이며 속도 차이가 아닙니다. 값이 없으면 —로 표시합니다. KB·MB·GB 등은 1,024 단위로 계산합니다.\n\n디스크 용량 막대는 사용 중인 공간과 여유 공간을 테마별 색상으로 구분합니다. 새 백업을 포함한 예상 증가는 주황색, 예상 감소는 녹색입니다. 작은 증감에도 최소 표시 폭을 적용합니다. 막대에 마우스를 올리면 현재 여유 공간과 임시 파일을 포함한 작업 중 최대 필요량을 볼 수 있습니다. 최종 결과가 들어갈 공간이 있어도 작업 중 공간이 부족하면 빨간색으로 경고합니다. 여러 파일을 처리할 때는 앞서 교체한 파일의 용량 변화까지 반영합니다. 재압축 직전에 실제 공간을 다시 확인합니다.",
    ),
    (
        "dates",
        "Modified dates and New To Old sorting",
        "수정 날짜와 New To Old 정렬",
        "Preserve modified date keeps the outer VAR's original modified timestamp after repacking. It is enabled by default and remembered. Turning it off updates that timestamp to the repack time. ZIP entry dates are preserved separately. Date modified is the outer file timestamp shown in Windows File Explorer, displayed in local time. Last repack is a separate local record of the last confirmed repack, even if the file date is preserved. Restore does not set it to the restore time. A dash means there is no matching record; unknown dates sort last in both directions.\n\nPreserving the outer date helps prevent date-based New To Old Package sorting from treating a repacked file as newly modified. Other tools may use different timestamps or cached data; this option does not control their sorting or caches. Restore uses the backup file’s modified date.",
        "‘수정 날짜 유지’를 켜면 재압축한 VAR 파일의 ‘수정한 날짜’가 Windows 파일 탐색기에서 원래 날짜로 유지됩니다. 기본값은 켜짐이며 마지막 선택을 기억합니다. 끄면 재압축 시각으로 바뀝니다. 어느 쪽을 선택해도 VAR 내부 파일의 날짜는 유지됩니다.\n\nVaM의 New To Old 정렬에서는 수정 날짜가 바뀐 패키지가 새 파일처럼 표시될 수 있습니다. 이 순서를 유지하려면 옵션을 켜 두세요. 다른 시각이나 캐시를 사용하는 정렬까지 제어하는 기능은 아닙니다.\n\n‘최근 재압축 날짜’는 옵션과 관계없이 앱이 마지막으로 재압축에 성공한 시각입니다. 복구한 시각으로 갱신되지는 않습니다. 일치하는 기록이 없으면 대시(—)로 표시하고 정렬 방향과 관계없이 목록 마지막에 배치합니다. 모든 시각은 현지 시간 기준입니다. 복구하면 백업 파일의 수정한 날짜를 사용합니다.",
    ),
    (
        "backup-choice",
        "Create backup",
        "백업 생성",
        "On by default. VARrecomp first writes and verifies the repacked file. If no backup exists, it then moves the original to VARrecomp Backups as a .var.bak and places the verified file at the original location. Repacking never overwrites a previous backup. Skipped VARs do not create backups.\n\nClearing Create backup takes effect immediately, without a confirmation prompt. The label and warning icon turn red. If no backup exists, the app cannot restore the original. Estimates exclude new backups but still include temporary space. The replacement is still verified.\n\nYou can turn backups back on between jobs. Refreshing the same folder keeps your choice. Opening another folder or restarting the app turns backups back on.",
        "기본값은 켜짐입니다. 재압축한 파일을 먼저 만들고 검증합니다. 백업이 없으면 원본을 VARrecomp Backups 폴더로 옮겨 .bak을 붙이고, 원래 위치에 검증한 파일을 넣습니다. 재압축할 때 기존 백업을 덮어쓰거나 지우지 않습니다. 이미 무압축이라 건너뛴 VAR은 새로 백업하지 않습니다.\n\n‘백업 생성’을 해제하면 별도 확인 없이 즉시 적용되고, 항목 이름과 경고 아이콘이 빨간색으로 표시됩니다. 기존 백업이 없으면 이 앱으로 원본을 복구할 수 없습니다. 예상 용량에서 새 백업만 제외되며 임시 공간과 결과 검증은 여전히 필요합니다.\n\n작업 사이에 다시 켤 수 있습니다. 같은 폴더를 새로 고쳐도 설정은 유지되며 다른 폴더를 열거나 앱을 재시작하면 자동으로 켜집니다.",
    ),
    (
        "readonly",
        "Auto-clear read-only",
        "읽기 전용 자동 해제",
        "Off by default. You can still calculate a readable, read-only VAR. Repacking skips it unless you enable this option. Enable it only if you want those files replaced with writable VARs.\n\nOnly successful replacement makes a VAR writable. This does not unlock the whole folder or bypass access permissions. Unchanged files, including packages already uncompressed, keep their attributes. A read-only original stays read-only in the backup and after restoration. This option only affects repacking. The setting resets to off when you open a different folder or restart the app.",
        "기본값은 꺼짐입니다. 읽기 전용 VAR도 내용을 읽을 수 있으면 계산은 가능하지만 재압축에서는 건너뜁니다. 해당 파일을 쓰기 가능한 VAR로 교체하려는 경우에만 켜세요.\n\n실제로 교체된 VAR만 쓰기 가능해집니다. 폴더 전체의 속성을 변경하거나 접근 권한을 우회하지 않습니다. 이미 무압축인 파일 등 교체하지 않은 파일은 원래 속성을 유지합니다. 읽기 전용 원본은 백업으로 옮긴 뒤에도, 복구한 뒤에도 읽기 전용입니다. 이 옵션은 재압축에만 적용합니다. 다른 폴더를 열거나 앱을 재시작하면 자동으로 꺼집니다.",
    ),
    (
        "activity",
        "Reviewing and copying results",
        "결과 확인과 복사",
        "The bottom status bar shows the job result between Recent activity and Copy diagnostics. Click Recent activity to expand or collapse the log below it.\n\nOpen Issues to review problems in the last job. Use Copy details to copy those issues. Hover over Skipped to distinguish read-only from already uncompressed VARs. In Recent activity, drag to select one or more lines. While selected, the view pauses so you can copy the text. Click elsewhere to resume. With the text focused, Ctrl+A selects the activity text and Ctrl+C copies the selection. Right-click for Copy or Copy all.\n\nActivity and issue details can contain file names and paths. Review them before sharing. For a report without names and paths, use Copy diagnostics.",
        "하단 상태 표시줄에서 ‘최근 활동’과 ‘진단 정보 복사’ 사이에 작업 결과가 표시됩니다. ‘최근 활동’을 누르면 그 아래에 기록이 펼쳐지고, 다시 누르면 접힙니다.\n\n‘문제 보기’에서 마지막 작업의 문제를 확인하고 ‘상세 복사’로 복사할 수 있습니다. ‘건너뜀’에 마우스를 올리면 읽기 전용과 이미 무압축인 항목의 수가 각각 표시됩니다. ‘최근 활동’에서 여러 줄을 드래그해 선택하면 복사하는 동안 화면 갱신이 일시 정지합니다. 다른 곳을 클릭하면 다시 갱신합니다. 활동 내용을 클릭한 뒤 Ctrl+A를 누르면 활동 내용 전체를 선택하고, Ctrl+C로 선택한 내용을 복사합니다. 우클릭 메뉴의 ‘복사’와 ‘전체 복사’도 사용할 수 있습니다.\n\n활동 기록과 문제 상세 내용에는 파일명과 경로가 포함될 수 있습니다. 공유 전에 내용을 확인하세요. 파일명과 경로를 뺀 보고서는 ‘진단 정보 복사’를 이용하세요.",
    ),
    (
        "backups",
        "Backup location and restore",
        "백업 위치와 복구",
        "Backups are in <selected folder>\\VARrecomp Backups\\<name>.var.bak. A backup may hold an earlier version if a different VAR later used the same name. Check the name and dates before restoring.\n\nBackup date is when this app moved the original. It comes from local records, not the file’s creation date. A dash (—) means no matching record is available. You can still restore the file. Hover over the date to see the modified date that will be restored. VAR present describes the VAR, not the backup.\n\nAfter confirmation, the app moves the .var.bak back to the VAR folder and removes the .bak suffix. It replaces an existing VAR without saving an extra copy, or fills an empty location. No .bak remains after a successful restore. You do not need space for another full copy. Backup and restore must stay on the same volume.\n\nEmpty backups cannot be used. Restore moves the file as-is without inspecting its ZIP contents. A damaged backup will not be repaired.\n\nAfter a restore, only successfully restored VARs move to the top of the full file list. They are not automatically checked. Restoring clears the estimated size and change. Calculate again to update these values.\n\nChoose Show restored files on the status bar to see only those files, highlighted. Back to all files restores your previous search, sort order and selection.",
        "백업 위치는 <선택한 폴더>\\VARrecomp Backups\\<파일명>.var.bak입니다. 나중에 같은 이름의 다른 VAR로 바꾸더라도 처음 백업한 파일이 남아 있습니다. 복구 전에 파일명과 날짜를 확인하세요.\n\n‘백업 날짜’는 앱이 원본을 백업 폴더로 옮긴 시각입니다. 파일의 만든 날짜가 아니라 이 PC에 저장한 기록을 사용합니다. 일치하는 기록이 없으면 대시(—)가 표시되지만 복구는 가능합니다. 날짜에 마우스를 올리면 복구할 때 적용되는 수정 날짜를 볼 수 있습니다. ‘VAR 파일 유무’는 VAR 폴더에 해당 파일이 있는지 표시합니다.\n\n복구를 확인하면 .var.bak 파일을 VAR 폴더로 옮기면서 .bak을 뗍니다. 같은 이름의 VAR이 있으면 추가 보존본 없이 덮어쓰고, 없으면 원래 위치에 되돌려 놓습니다. 복구 후 .bak은 남지 않습니다. 파일 전체를 복사할 여유 공간은 필요하지 않습니다. 백업과 복구는 같은 볼륨 안에서만 가능합니다.\n\n0바이트 백업은 사용할 수 없습니다. 복구할 때는 ZIP 내용을 검사하지 않고 파일을 그대로 이동하므로 손상된 백업을 복구해도 손상은 그대로입니다.\n\n복구가 끝나면 이번에 복구에 성공한 VAR만 전체 파일 목록 맨 위에 모입니다. 자동으로 체크하지 않습니다. 복구하면 예상 크기와 증감률이 초기화되므로 값을 확인하려면 다시 계산하세요.\n\n상태 표시줄에서 ‘복구한 파일 보기’를 누르면 해당 파일만 따로 모아 강조해 표시합니다. ‘전체 목록으로 돌아가기’를 누르면 이전 검색어와 정렬 순서, 선택 상태가 복원됩니다.",
    ),
    (
        "state",
        "Remembered information and language",
        "정보 유지와 언어",
        "Switching languages does not change file names, paths, backup identities or saved state codes. Older activity records retain their original text; new translatable records follow the selected language. Technical error details retain their original wording.\n\nSettings: %LOCALAPPDATA%\\VARrecomp\\app_state.json\nFolder records: %LOCALAPPDATA%\\VARrecomp\\folders\\<folder key>.json\nCalculations are reused only when the actual file identity and metadata still match. Last folder, dates option, window placement, file sort and selected files are retained. An interrupted batch does not resume automatically. For a first backup, the app temporarily records the move in the local data folder until replacement or rollback finishes. If interrupted, leave the record in place and restart with VaM closed. .previous files are recovery copies of settings, not extra VAR backups.\n\nIf settings cannot be read, you can browse and calculate without saving. To repack or restore, resolve the access issue and restart VARrecomp. If a folder record is unavailable, check access and load that folder again.",
        "한글이 표시되지 않으면 Windows에서 한국어 글꼴을 설치하고 앱을 다시 실행하세요. 언어 전환은 화면 표시만 바꾸며 파일명·경로·백업 식별 정보·저장 상태 코드를 번역하지 않습니다. 기존 활동 기록은 원문을 유지하고 새 기록은 가능한 경우 선택 언어로 표시합니다. 기술 오류 상세 정보도 원문을 보존합니다.\n\n설정: %LOCALAPPDATA%\\VARrecomp\\app_state.json\n폴더 기록: %LOCALAPPDATA%\\VARrecomp\\folders\\<폴더 식별자>.json\n실제 파일의 식별 정보와 메타데이터가 같을 때만 계산 결과를 재사용합니다. 마지막 폴더·날짜 옵션·창 위치·파일 정렬·선택 항목을 기억합니다. 중단된 일괄 작업은 자동 재개하지 않습니다. 첫 백업을 만들 때는 파일 교체나 원상복구가 끝날 때까지 로컬 데이터 폴더에 이동 기록을 임시로 남깁니다. 도중에 앱이 종료되면 기록을 지우지 말고 VaM을 닫은 뒤 앱을 다시 실행하세요. .previous 파일은 설정 복구용 이전 정상본이며 추가 VAR 백업이 아닙니다.\n\n설정을 읽지 못하면 저장 없이 조회와 계산만 할 수 있습니다. 재압축·복구를 하려면 접근 문제를 해결한 뒤 앱을 다시 실행하세요. 폴더 기록을 읽지 못하면 접근 권한을 확인하고 다시 불러오세요.",
    ),
    (
        "delete-backups",
        "Permanently deleting backups",
        "백업 영구 삭제",
        "Check only the .var.bak files to remove. The red button immediately deletes the selected backups without confirmation or the Recycle Bin. No VAR file is changed or required.\n\nRead-only backups are deleted even when Auto-clear read-only is off. If deletion fails or you stop the job, remaining backups keep their original attributes. Completed deletions cannot be undone.",
        "삭제할 .var.bak 파일만 체크하세요. 빨간 버튼을 누르면 선택한 백업만 즉시 삭제합니다. 다시 묻지 않으며 휴지통을 거치지 않습니다. VAR 파일이 없어도 삭제할 수 있고, 기존 VAR은 변경하지 않습니다.\n\n‘읽기 전용 자동 해제’가 꺼져 있어도 읽기 전용 백업은 삭제됩니다. 삭제에 실패하거나 작업을 중지해도 남은 백업은 원래 속성을 유지합니다. 이미 삭제한 백업은 되돌릴 수 없습니다.",
    ),
    (
        "remove",
        "Removing VARrecomp or its data",
        "프로그램·데이터 삭제",
        concat!(
            "Close VARrecomp, then delete VARrecomp ",
            env!("VARRECOMP_DISPLAY_VERSION"),
            ".exe and its optional desktop shortcut. To remove saved information before uninstalling, choose Settings → Delete local data → Delete and exit. This clears settings, history, calculations, selections, last repack dates, backup dates and diagnostic logs in %LOCALAPPDATA%\\VARrecomp, including recovery copies of saved settings. After a successful reset the next launch starts in English without a selected folder. Neither action undoes repacks or changes VAR files, their modified dates or the originals in each folder’s VARrecomp Backups. Restore any originals you need BEFORE permanently deleting backups."
        ),
        concat!(
            "앱을 닫고 VARrecomp ",
            env!("VARRECOMP_DISPLAY_VERSION"),
            ".exe와 바탕화면 바로가기를 삭제하면 프로그램이 제거됩니다. 저장 정보도 지우려면 제거 전에 ‘환경설정 → 로컬 데이터 삭제 → 삭제 후 종료’를 선택하세요. %LOCALAPPDATA%\\VARrecomp의 설정, 활동 기록, 계산·선택 결과, 최근 재압축 날짜, 백업 날짜, 진단 로그와 설정 복원본을 삭제합니다. 삭제가 완료되면 다음 실행 시 폴더가 선택되지 않은 상태로 영어로 시작합니다. 프로그램이나 로컬 데이터를 삭제해도 재압축은 되돌려지지 않으며 VAR 파일과 수정 날짜, 각 폴더의 VARrecomp Backups는 그대로 유지됩니다. 백업을 영구 삭제하기 전에 필요한 원본을 먼저 복구하세요."
        ),
    ),
    (
        "diagnostics",
        "Reporting a problem",
        "진단 정보 복사와 오류 제보",
        "Immediately after a failure, choose Copy diagnostics on the right of the status bar. The English report includes the app version, Windows build, known operation and phase, available error codes, VAR and backup information, the current and last requested backup and read-only settings when available, and recent events. Unknown values are marked or omitted. Raw paths, account and package names are not included. Review before sharing. Nothing is sent automatically. Include the steps that triggered the issue. If the app cannot start, see Stopping and errors below.",
        "오류가 발생하면 폴더를 바꾸거나 앱을 닫기 전에 상태 표시줄 오른쪽의 ‘진단 정보 복사’를 누르세요. 앱 버전, Windows 빌드, 작업 종류와 단계, 오류 코드, VAR 변경 여부와 백업 유무, 현재와 마지막 재압축 요청 시의 백업 생성·읽기 전용 자동 해제 옵션, 최근 활동 요약을 영문으로 복사합니다. 확인되지 않은 값은 생략하거나 unknown으로 표시합니다. 경로·사용자명·패키지명은 제외합니다. 자동으로 전송되지 않습니다. 내용을 검토한 뒤 오류가 발생한 순서와 함께 전달하세요. 앱을 시작할 수 없는 경우 아래 ‘중지와 오류’를 참고하세요.",
    ),
    (
        "errors",
        "Stopping and errors",
        "중지와 오류",
        "Drag the top edge of Recent activity to resize it. Click its title to collapse or expand. The last height is remembered.\n\nStop safely leaves completed files in place and preserves calculations for files not yet started. Once an original moves to backup, the stop request waits until that file is replaced or rollback is attempted. The overall bar counts files; the percentage beside each phase tracks only that phase. Cancel reading lets you leave a slow folder or backup-list read; results arriving after cancellation are ignored. Closing during a file operation asks to stop safely before exiting. You can read Help while a job runs, and progress/Stop remain visible.\n\nIf the app closes unexpectedly between moves, restart it with VaM closed. When the VAR is missing and the saved job and backup match, VARrecomp tries to move the original back. It will not overwrite a file that appeared in the meantime. If recovery is uncertain, keep both files and review the message.\n\nCompleted with warnings means a file operation succeeded but a related step needs attention; open Issues and Recent activity for details. Needs review is more serious: a replacement may have happened, but the final destination could not be verified. Do not blindly retry. Refresh, inspect the affected VAR and any existing backup, and read the activity details.\n\nNormal confirmations and errors stay inside this window. Folder selection uses the standard Windows dialog. Only failures that prevent the normal UI from opening use a simple Windows error message; no separate character artwork or animation is loaded for that message. Diagnostic details are normally saved to %LOCALAPPDATA%\\VARrecomp\\diagnostic-rust.log. If saving fails, the error message says so instead of claiming a current log exists. Diagnostic logging failure alone does not prevent the app from opening.",
        "상태 표시줄 위쪽 경계선을 드래그하면 ‘최근 활동’ 높이를 바꿀 수 있습니다. 제목을 누르면 접거나 펼치며, 마지막 높이를 기억합니다.\n\n‘안전하게 중지’는 완료한 파일은 그대로 두고 아직 시작하지 않은 파일의 계산 결과를 유지합니다. 원본을 백업으로 옮긴 직후에는 해당 파일을 교체하거나 원상복구를 시도한 뒤 중지합니다. 전체 진행률은 파일 개수 기준이며, 각 단계 옆의 백분율은 해당 단계만 표시합니다. 읽기 취소는 느린 폴더·백업 목록 읽기에서 빠져나오는 기능이며 취소 후 도착한 결과는 무시합니다. 파일 작업 중 종료를 누르면 안전하게 중지한 뒤 종료할지 확인합니다. 작업 중에도 도움말을 읽을 수 있고 진행 상태·중지 버튼은 계속 보입니다.\n\n파일을 옮기는 도중 앱이 강제 종료되면 VaM을 닫고 앱을 다시 실행하세요. VAR이 없고 작업 기록과 백업이 일치하면 원본을 되돌리려고 시도합니다. 그사이 생긴 파일은 덮어쓰지 않습니다. 원상복구 여부가 불분명하면 파일을 지우지 말고 안내를 확인하세요.\n\n주의 사항이 표시되면 파일 작업은 완료됐더라도 ‘문제 보기’와 ‘최근 활동’에서 상세 내용을 확인하세요. ‘확인 필요’ 상태에서는 특히 주의하세요. 교체가 이루어졌지만 최종 파일을 검증하지 못했을 수 있으므로 무작정 재시도하지 마세요. 새로 고침 후 해당 VAR 파일과 백업(있는 경우)을 확인하고 활동 기록의 상세 내용을 읽어 주세요.\n\n일반 확인·오류 안내는 이 창 안에서 표시합니다. 폴더 선택에는 Windows 표준 대화 상자를 사용합니다. 정상 UI 자체를 열 수 없는 시작 실패만 기본 Windows 오류 메시지로 안내하며 별도 캐릭터 그림이나 애니메이션은 쓰지 않습니다. 진단 기록은 보통 %LOCALAPPDATA%\\VARrecomp\\diagnostic-rust.log에 저장합니다. 기록 저장에 실패하면 최신 기록이 있다고 안내하지 않고 저장 실패를 알립니다. 진단 기록 저장 실패만으로 앱 실행을 막지는 않습니다.",
    ),
    (
        "distribution",
        "Running and shortcuts",
        "실행과 바로가기",
        concat!(
            "Run VARrecomp ",
            env!("VARRECOMP_DISPLAY_VERSION"),
            ".exe. You do not need Python, development tools, WebView2 or separate language/image files. Help, translations and the icon are compiled into the EXE. Settings and package backups remain separate user data. Distribute only VARrecomp ",
            env!("VARRECOMP_DISPLAY_VERSION"),
            ".exe. Read the VARrecomp license and third-party notices offline under Help → About. See Help → Changelog for the changes in this copy. The links in About open in your browser only when clicked. Before posting a public issue, use Copy diagnostics and check the text for personal information.\n\nSettings → Create / update desktop shortcut creates a shortcut to this EXE. When updating, run the new EXE and choose Create / update desktop shortcut to replace the recognized link in the same location. After moving the EXE, inspect the existing desktop shortcut. If it points to the old location, remove only that shortcut (not the EXE or any packages), then run the moved EXE and choose Create / update desktop shortcut again. An existing shortcut pointing elsewhere or containing custom settings is not silently overwritten. Keep unrelated or customized shortcuts."
        ),
        concat!(
            "VARrecomp ",
            env!("VARRECOMP_DISPLAY_VERSION"),
            ".exe를 실행하면 됩니다. Python·개발 도구·WebView2나 별도 언어·이미지 파일을 설치할 필요가 없습니다. 설명서·번역·아이콘은 EXE에 포함합니다. 설정과 패키지 백업은 별도 사용자 데이터로 저장합니다. 배포할 때는 VARrecomp ",
            env!("VARRECOMP_DISPLAY_VERSION"),
            ".exe 하나만 전달합니다. 도움말 → 프로그램 정보에서 VARrecomp 이용 조건과 외부 라이선스를 인터넷 없이 읽을 수 있습니다. 이 버전의 변경 사항은 도움말 → 업데이트 내역에서 확인하세요. 외부 링크는 클릭할 때만 브라우저에서 열립니다. 공개 오류 제보 전에는 진단 정보 복사를 사용하고 개인정보가 없는지 확인하세요.\n\n‘환경설정 → 바탕화면 바로가기 만들기·갱신’을 누르면 현재 EXE를 가리키는 VARrecomp 바로가기가 만들어집니다. 업데이트 시 새 EXE에서 이 버튼을 눌러 같은 위치의 기존 바로가기를 갱신하세요. EXE를 이동한 뒤에는 기존 바탕화면 바로가기의 대상을 확인하세요. 이전 위치를 가리킨다면 그 바로가기만 삭제하고(EXE나 패키지는 삭제하지 않음), 이동한 EXE를 실행하여 ‘바탕화면 바로가기 만들기·갱신’을 다시 누르세요. 다른 위치를 가리키거나 사용자 설정이 있는 바로가기는 임의로 덮어쓰지 않습니다. 다른 프로그램의 바로가기와 사용자 지정 바로가기는 유지하세요."
        ),
    ),
];

#[derive(Default, Clone)]
struct Reader {
    query: String,
    package: usize,
    doc: usize,
    page: usize,
    loaded: Option<(usize, usize)>,
    pages: std::sync::Arc<Vec<String>>,
}

fn pages(text: &str) -> Vec<String> {
    let mut output = vec![];
    let mut buf = String::new();
    let mut lines = 0;
    for c in text.chars() {
        buf.push(c);
        lines += usize::from(c == '\n');
        if lines >= 45 || buf.len() >= 6500 {
            output.push(std::mem::take(&mut buf));
            lines = 0;
        }
    }
    if !buf.is_empty() || output.is_empty() {
        output.push(buf);
    }
    output
}

fn license_reader(ui: &mut egui::Ui, l: Language) {
    let entries = match crate::licenses::catalog() {
        Ok(list) => list,
        Err(e) => {
            ui.label(e.to_string());
            return;
        }
    };
    let id = egui::Id::unique("offline-license-reader");
    let mut r = ui
        .ctx()
        .data_mut(|d| d.get_temp::<Reader>(id))
        .unwrap_or_default();
    ui.label(l.pick(
        "The original notices are embedded in this EXE. Search by component name.",
        "EXE에 포함된 원문입니다. 구성 요소 이름으로 검색할 수 있습니다.",
    ));
    ui.horizontal(|ui| {
        ui.label(l.pick("Search", "검색"));
        ui.text_edit_singleline(&mut r.query).on_hover_text(l.pick(
            "Filter components by name. Clear the search to see all components.",
            "구성 요소 이름으로 검색합니다. 검색어를 지우면 전체 목록이 표시됩니다.",
        ));
    });
    let query = r.query.trim().to_ascii_lowercase();
    let hits: Vec<_> = entries
        .iter()
        .enumerate()
        .filter(|(_, p)| p.name.to_ascii_lowercase().contains(&query))
        .collect();
    if hits.is_empty() {
        ui.label(l.pick("No matching components.", "일치하는 구성 요소가 없습니다."));
    } else {
        let old = r.package;
        if !hits.iter().any(|(i, _)| *i == r.package) {
            r.package = hits[0].0;
        }
        egui::ComboBox::from_id_salt("notices-package")
            .width(260.0)
            .selected_text(format!(
                "{} {}",
                entries[r.package].name, entries[r.package].version
            ))
            .show_ui(ui, |ui| {
                for (i, p) in hits {
                    ui.selectable_value(&mut r.package, i, format!("{} {}", p.name, p.version));
                }
            });
        if old != r.package {
            r.doc = 0;
        }
        let p = &entries[r.package];
        ui.label(&p.license);
        if !p.docs.is_empty() {
            r.doc = r.doc.min(p.docs.len() - 1);
            egui::ComboBox::from_id_salt("notices-document")
                .width(300.0)
                .selected_text(&p.docs[r.doc].name)
                .show_ui(ui, |ui| {
                    for (i, d) in p.docs.iter().enumerate() {
                        ui.selectable_value(&mut r.doc, i, &d.name);
                    }
                });
            if r.loaded != Some((r.package, r.doc)) {
                let text =
                    crate::licenses::read(&p.docs[r.doc].path).unwrap_or_else(|e| e.to_string());
                r.pages = pages(&text).into();
                r.page = 0;
                r.loaded = Some((r.package, r.doc));
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(r.page > 0, egui::Button::new(l.pick("Previous", "이전")))
                    .on_hover_text(
                        l.pick("Previous page of this document", "이 문서의 이전 페이지"),
                    )
                    .on_disabled_hover_text(l.pick("This is the first page.", "첫 페이지입니다."))
                    .clicked()
                {
                    r.page -= 1;
                }
                ui.label(format!("{} / {}", r.page + 1, r.pages.len()));
                if ui
                    .add_enabled(
                        r.page + 1 < r.pages.len(),
                        egui::Button::new(l.pick("Next", "다음")),
                    )
                    .on_hover_text(l.pick("Next page of this document", "이 문서의 다음 페이지"))
                    .on_disabled_hover_text(
                        l.pick("This is the last page.", "마지막 페이지입니다."),
                    )
                    .clicked()
                {
                    r.page += 1;
                }
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt(("notice-text", r.package, r.doc, r.page))
                .show(ui, |ui| {
                    if let Some(text) = r.pages.get(r.page) {
                        ui.add(egui::Label::new(text.as_str()).wrap().selectable(true));
                    }
                });
        }
    }
    ui.ctx().data_mut(|d| d.insert_temp(id, r));
}

fn quick_start(ui: &mut egui::Ui, text: &str) {
    let colors = theme::palette(ui);
    for (index, line) in text.lines().enumerate() {
        let (title, detail) = line.split_once('|').unwrap_or((line, ""));
        ui.horizontal_top(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::hover());
            ui.painter()
                .circle_filled(rect.center(), 12.0, colors.primary);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                index + 1,
                egui::FontId::proportional(13.0),
                colors.on_primary,
            );
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add(
                    egui::Label::new(RichText::new(title).strong().color(colors.accent))
                        .selectable(true),
                );
                ui.add(egui::Label::new(detail).wrap().selectable(true));
            });
        });
    }
}

fn optional_steps(ui: &mut egui::Ui, title: &str, text: &str) {
    let colors = theme::palette(ui);
    ui.separator();
    ui.strong(title);
    for line in text.lines() {
        if let Some((action, effect)) = line.split_once('|') {
            ui.horizontal_top(|ui| {
                ui.colored_label(colors.warning, action);
                ui.add(egui::Label::new(effect).wrap().selectable(true));
            });
        }
    }
}

fn overview_diagram(ui: &mut egui::Ui, l: Language) {
    let colors = theme::palette(ui);
    egui::Frame::new()
        .fill(colors.raised)
        .inner_margin(8)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::Grid::new("loading-steps")
                .spacing([14., 4.])
                .show(ui, |ui| {
                    ui.strong(l.pick("Before", "재압축 전"));
                    ui.colored_label(
                        colors.gold,
                        l.pick(
                            "VAR  →  Remove extra ZIP compression  →  Read file in VaM",
                            "VAR  →  추가 ZIP 압축 해제  →  VaM에서 파일 읽기",
                        ),
                    );
                    ui.end_row();
                    ui.strong(l.pick("After", "재압축 후"));
                    ui.colored_label(
                        colors.success,
                        l.pick(
                            "VAR  →  Read the same file in VaM",
                            "VAR  →  VaM에서 같은 파일 읽기",
                        ),
                    );
                    ui.end_row();
                });
        });
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Tab {
    #[default]
    Start,
    Overview,
    Manual,
    Changelog,
    About,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Document {
    License,
    Notices,
}

#[derive(Default)]
pub(super) struct View {
    pub tab: Tab,
    pub document: Option<Document>,
    license_language: Option<Language>,
    icon: Option<egui::TextureHandle>,
    professor: Option<egui::TextureHandle>,
    creator: Option<egui::TextureHandle>,
}

#[derive(Default)]
pub(super) struct Actions {
    pub source: bool,
    pub link: Option<ProjectLink>,
}

fn watermark_rect(body: egui::Rect) -> egui::Rect {
    // The artwork in the square PNG ends at ~87% of its height. Anchor that
    // edge, not the transparent bottom margin, to the help viewport.
    let side = 212_f32
        .min((body.width() - 12.).max(0.))
        .min(((body.height() - 12.) / 0.87).max(0.));
    egui::Rect::from_min_size(
        egui::pos2(body.right() - side - 6., body.bottom() - 9. - side * 0.87),
        egui::vec2(side, side),
    )
}

fn paint_professor(ui: &egui::Ui, view: &mut View) {
    let texture = view.professor.get_or_insert_with(|| {
        let image = crate::branding::professor_image().expect("verified professor PNG");
        ui.ctx()
            .load_texture("professor", image, egui::TextureOptions::LINEAR)
    });
    // This belongs to the viewport, not the scrollable help: no widget, hit
    // testing or layout reservation, even where text overlaps the watermark.
    let area = ui.available_rect_before_wrap();
    let clip = area;
    let rect = watermark_rect(clip);
    if !rect.is_positive() {
        return;
    }
    ui.painter().with_clip_rect(clip).image(
        texture.id(),
        rect,
        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
        egui::Color32::from_white_alpha(89),
    );
}

pub(super) fn show(ui: &mut egui::Ui, l: Language, view: &mut View) -> Actions {
    let colors = theme::palette(ui);
    let mut actions = Actions::default();
    if let Some(document) = view.document {
        ui.horizontal(|ui| {
            if ui.button(l.pick("‹ About", "‹ 프로그램 정보")).clicked() {
                view.document = None;
            }
            ui.heading(about::document_title(document, l));
        });
        ui.separator();
        match document {
            Document::Notices => license_reader(ui, l),
            Document::License => about::license(ui, l, &mut view.license_language),
        }
        return actions;
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 19.0;
        for (tab, en, ko) in [
            (Tab::Start, "Quick Start", "사용 방법"),
            (Tab::Overview, "Overview", "개요"),
            (Tab::Manual, "Manual", "설명서"),
            (Tab::Changelog, "Changelog", "업데이트 내역"),
            (Tab::About, "About", "프로그램 정보"),
        ] {
            let selected = tab == view.tab;
            let title = RichText::new(l.pick(en, ko)).strong().color(if selected {
                colors.text
            } else {
                colors.muted
            });
            let button = ui
                .add(
                    egui::Button::new(title)
                        .frame(false)
                        .min_size(egui::vec2(0.0, 28.0)),
                )
                .on_hover_text(match tab {
                    Tab::Start => l.pick(
                        "Steps to repack and restore VAR files",
                        "VAR 재압축과 백업 복구 순서를 확인합니다.",
                    ),
                    Tab::Overview => l.pick(
                        "How repacking affects loading and disk usage",
                        "재압축이 로딩과 디스크 사용량에 미치는 영향을 설명합니다.",
                    ),
                    Tab::Manual => l.pick(
                        "Options, shortcuts and troubleshooting",
                        "설정, 단축키와 문제 해결 방법을 확인합니다.",
                    ),
                    Tab::Changelog => l.pick(
                        "Changes by VARrecomp version",
                        "VARrecomp의 버전별 변경 사항을 확인합니다.",
                    ),
                    Tab::About => l.pick(
                        "Version, creator, links and licenses",
                        "버전, 제작자, 링크와 이용 조건을 확인합니다.",
                    ),
                });
            if selected || button.hovered() {
                ui.painter().line_segment(
                    [button.rect.left_bottom(), button.rect.right_bottom()],
                    egui::Stroke::new(2.0, if selected { colors.gold } else { colors.border }),
                );
            }
            if button.clicked() {
                view.tab = tab;
            }
        }
    });
    ui.separator();
    match view.tab {
        Tab::Start | Tab::Overview | Tab::Manual => {
            paint_professor(ui, view);
            actions.source = contents(ui, l, view.tab);
        }
        Tab::Changelog => about::changelog(ui, l),
        Tab::About => actions.link = about::show(ui, l, view),
    }
    actions
}

pub(super) fn contents(ui: &mut egui::Ui, language: Language, tab: Tab) -> bool {
    egui::ScrollArea::vertical()
        .id_salt(("help-body", tab))
        .max_height(ui.available_height().max(48.0))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let mut open_source = false;
            for &(id, title_en, title_ko, en, ko) in SECTIONS {
                let category = match id {
                    "overview" | "background" | "expectations" => Tab::Overview,
                    "workflow" | "optional" => Tab::Start,
                    _ => Tab::Manual,
                };
                if category != tab {
                    continue;
                }
                if id == "workflow" {
                    quick_start(ui, language.pick(en, ko));
                    continue;
                }
                if id == "optional" {
                    optional_steps(ui, language.pick(title_en, title_ko), language.pick(en, ko));
                    continue;
                }
                let title = RichText::new(language.pick(title_en, title_ko)).strong();
                let body = |ui: &mut egui::Ui| {
                    if id == "overview" {
                        overview_diagram(ui, language);
                    }
                    ui.add(egui::Label::new(language.pick(en, ko)).selectable(true));
                };
                if id == "background" {
                    let mut title_clicked = false;
                    let mut header =
                        egui::collapsing_header::CollapsingState::load_with_default_open(
                            ui.ctx(),
                            ui.make_persistent_id(id),
                            false,
                        )
                        .show_header(ui, |ui| {
                            title_clicked = ui.add(egui::Button::new(title).frame(false)).clicked();
                            open_source = ui
                                .link(language.pick("Official Patch Notes ↗", "공식 패치 노트 ↗"))
                                .on_hover_text(VAM_PATCH_NOTES)
                                .clicked();
                        });
                    if title_clicked {
                        header.toggle();
                    }
                    header.body(body);
                } else {
                    egui::CollapsingHeader::new(title)
                        .id_salt(id)
                        .default_open(id == "overview")
                        .show(ui, body);
                }
            }
            open_source
        })
        .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn professor_is_anchored_and_fits_short_windows() {
        for height in [378., 187., 149., 120., 57.] {
            let body = egui::Rect::from_min_size(egui::pos2(8., 95.), egui::vec2(750., height));
            let image = watermark_rect(body);
            assert!(image.width() <= 212.01 && image.width() > 0.);
            assert!(image.top() > body.top());
            assert!((image.right() - (body.right() - 6.)).abs() < 0.01);
            assert!((image.top() + image.height() * 0.87 - (body.bottom() - 9.)).abs() < 0.01);
            if height > 200. {
                assert_eq!(image.width(), 212.);
            }
        }
    }
    #[test]
    fn offline_reader_preserves_all_original_text_across_pages() {
        let text = "Copyright 😀 한글\n".repeat(1600);
        let chunks = pages(&text);
        assert!(chunks.len() > 1);
        assert_eq!(chunks.concat(), text);
        assert!(!pages("").is_empty());
        assert!(crate::licenses::verify().unwrap() > 100);
    }

    #[test]
    fn removal_and_standalone_guidance_distinguish_backups_from_profile() {
        let remove = SECTIONS.iter().find(|s| s.0 == "remove").unwrap();
        for text in [remove.3, remove.4] {
            assert!(
                text.contains("VARrecomp Backups")
                    && text.contains("%LOCALAPPDATA%")
                    && !text.contains("%APPDATA%")
                    && text.contains(crate::platform::EXE_NAME)
            );
            assert!(!text.contains("VARrecomp\\backup"));
        }
        let distribution = SECTIONS.iter().find(|s| s.0 == "distribution").unwrap();
        assert!(!distribution.3.contains("release ZIP") && !distribution.4.contains("배포 ZIP"));
    }

    #[test]
    fn settings_guide_distinguishes_restoring_preferences_from_erasing_records() {
        for language in [Language::English, Language::Korean] {
            let body = |id| {
                let section = SECTIONS.iter().find(|s| s.0 == id).unwrap();
                language.pick(section.3, section.4)
            };
            let settings = body("preferences");
            for name in [
                "VARrecomp Original",
                "DMRZ Classic",
                "DMRZ Modern",
                "DMRZ Premium",
                "A / 가",
            ] {
                assert!(settings.contains(name), "{name}");
            }
            for (en, ko) in [
                ("animation", "애니메이션"),
                ("progress", "진행률"),
                ("interrupted file moves", "중단된 파일 이동"),
                (
                    "calculations and history are kept",
                    "계산 결과와 활동 기록은 유지",
                ),
                ("after confirmation", "확인 후"),
            ] {
                let phrase = language.pick(en, ko);
                assert!(settings.contains(phrase), "{phrase}");
            }
            let shortcut = language.pick(
                "Settings → Create / update desktop shortcut",
                "환경설정 → 바탕화면 바로가기 만들기·갱신",
            );
            let delete = language.pick(
                "Settings → Delete local data → Delete and exit",
                "환경설정 → 로컬 데이터 삭제 → 삭제 후 종료",
            );
            assert!(body("distribution").contains(shortcut));
            assert!(body("remove").contains(delete));
        }
    }

    #[test]
    fn overview_and_workflow_use_the_same_terms_as_the_interface() {
        let section = |id| SECTIONS.iter().find(|s| s.0 == id).unwrap();
        let overview = section("overview");
        assert!(!overview.3.contains("STORED") && !overview.4.contains("STORED"));
        let workflow = section("workflow");
        assert!(workflow.3.starts_with("Choose VAR folder…|"));
        assert!(workflow.4.starts_with("VAR 폴더 선택…|"));
        for label in [
            "선택 항목 계산",
            "선택 항목 재압축",
            "수정 날짜 유지",
            "백업 생성",
            "문제 보기",
        ] {
            assert!(workflow.4.contains(label), "{label}");
        }
        let optional = section("optional");
        for (steps, extra) in [(workflow.3, optional.3), (workflow.4, optional.4)] {
            assert_eq!(steps.lines().count(), 6);
            assert_eq!(extra.lines().count(), 2);
            assert!(
                steps
                    .lines()
                    .chain(extra.lines())
                    .all(|line| line.contains('|'))
            );
            assert!(steps.contains("Ctrl+F"));
        }
        assert!(!workflow.4.contains("선택 항목 복구"));
        assert!(optional.4.contains("선택 항목 복구"));
        assert!(optional.3.contains("Delete permanently"));
        assert!(section("selection").4.contains("숨겨진 선택 해제"));
        for language in [Language::English, Language::Korean] {
            let body = |id| {
                let s = section(id);
                language.pick(s.3, s.4)
            };
            assert!(body("selection").contains("F5") && body("selection").contains(".var.bak"));
            assert!(
                body("backups").contains(language.pick("Show restored files", "복구한 파일 보기"))
            );
            assert!(
                body("backups")
                    .contains(language.pick("Back to all files", "전체 목록으로 돌아가기"))
            );
            assert!(
                body("backup-choice")
                    .contains(language.pick("without a confirmation prompt", "별도 확인 없이"))
            );
        }
        let timing = section("timing");
        for label in [
            "Est. calculation",
            "Est. repack",
            "Estimated time remaining",
            "Recent activity",
        ] {
            assert!(timing.3.contains(label), "{label}");
        }
        for label in ["계산 예상", "재압축 예상", "예상 남은 시간", "최근 활동"]
        {
            assert!(timing.4.contains(label), "{label}");
        }
        assert!(section("backup-choice").3.starts_with("On by default"));
        assert!(section("readonly").3.starts_with("Off by default"));
        assert!(section("activity").4.contains("Ctrl+C"));
        assert!(section("access").3.contains("Check again"));
        assert!(section("access").4.contains("다시 확인"));
    }
    #[test]
    fn both_languages_explain_sort_menus_and_temporary_results() {
        let section = SECTIONS.iter().find(|s| s.0 == "sorting").unwrap();
        for language in [Language::English, Language::Korean] {
            let text = language.pick(section.3, section.4);
            for (en, ko) in [
                ("State", "상태"),
                ("Backup", "백업"),
                ("VAR present", "VAR 파일 유무"),
                ("left-click", "좌클릭"),
                ("Right-click", "우클릭"),
                ("current view", "현재 표시된 목록"),
                ("no matches are disabled", "0개인 분류는 선택할 수 없습니다"),
                ("filename A–Z", "파일명 오름차순"),
                ("this run", "이번에 계산에 성공한"),
                ("stay checked", "체크된 채"),
                ("uncompressed", "무압축"),
                ("Show restored files", "복구한 파일 보기"),
                (
                    "successfully restored in this batch",
                    "이번에 복구에 성공한",
                ),
                ("not automatically checked", "자동으로 체크하지 않습니다"),
                ("next calculation or restore", "다음 계산이나 복구"),
                ("Clear all checks", "체크를 모두 해제"),
                ("restart", "다시 시작"),
            ] {
                let phrase = language.pick(en, ko);
                assert!(text.contains(phrase), "{phrase}");
            }
        }
    }

    #[test]
    fn manual_is_complete_in_both_languages() {
        let mut ids = std::collections::BTreeSet::new();
        for &(id, title_en, title_ko, en, ko) in SECTIONS {
            assert!(ids.insert(id));
            assert!(!title_en.is_empty() && !title_ko.is_empty());
            assert!(en.len() > 100 && ko.len() > 100);
        }
        assert!(
            SECTIONS
                .iter()
                .any(|s| s.3.contains("1.20.0.4") && s.4.contains("1.20.0.4"))
        );
    }

    #[test]
    fn manual_and_quick_start_describe_move_semantics_in_both_languages() {
        for language in [Language::English, Language::Korean] {
            let body = |id| {
                let section = SECTIONS.iter().find(|section| section.0 == id).unwrap();
                language.pick(section.3, section.4)
            };
            let space = body("expectations");
            assert!(space.contains("112 MB") && !space.contains("212 MB"));
            for id in ["optional", "backups"] {
                assert!(
                    body(id).contains(language.pick("No .bak remains", ".bak은 남지 않습니다"))
                );
            }
            let backup = body("backups");
            assert!(
                backup.contains(language.pick("top of the full file list", "전체 파일 목록 맨 위"))
            );
            assert!(!backup.contains(language.pick("rows appear at the bottom", "목록 맨 아래")));
            assert!(
                body("activity").contains(language.pick("bottom status bar", "하단 상태 표시줄"))
            );
            assert!(
                backup.contains(language.pick("without saving an extra copy", "추가 보존본 없이"))
            );
            assert!(
                backup.contains('—')
                    && backup.contains(language.pick("local records", "이 PC에 저장한 기록"))
            );
            assert!(body("readonly").contains(language.pick("after restoration", "복구한 뒤에도")));
            assert!(body("optional").contains(language.pick("read-only", "읽기 전용")));
            let deletion = body("delete-backups");
            for (en, ko) in [
                (
                    "Auto-clear read-only is off",
                    "‘읽기 전용 자동 해제’가 꺼져 있어도",
                ),
                ("keep their original attributes", "원래 속성을 유지"),
                ("No VAR file is changed", "기존 VAR은 변경하지 않습니다"),
            ] {
                assert!(deletion.contains(language.pick(en, ko)));
            }
            assert!(
                body("errors").contains(language.pick("will not overwrite", "덮어쓰지 않습니다"))
            );
        }
    }

    #[test]
    fn portable_move_and_diagnostic_failure_guidance_are_explicit() {
        let distribution = SECTIONS
            .iter()
            .find(|section| section.0 == "distribution")
            .unwrap();
        assert!(
            distribution
                .3
                .contains("remove only that shortcut (not the EXE or any packages)")
        );
        assert!(
            distribution
                .4
                .contains("그 바로가기만 삭제하고(EXE나 패키지는 삭제하지 않음)")
        );
        let errors = SECTIONS
            .iter()
            .find(|section| section.0 == "errors")
            .unwrap();
        assert!(errors.3.contains("If saving fails"));
        assert!(errors.4.contains("기록 저장에 실패하면"));
    }
}
