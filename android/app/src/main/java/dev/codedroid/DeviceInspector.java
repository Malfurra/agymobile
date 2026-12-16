package dev.codedroid;

import android.app.ActivityManager;
import android.content.Context;
import android.content.pm.ApplicationInfo;
import android.content.pm.InstallSourceInfo;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.os.Build;
import android.os.Environment;
import android.os.StatFs;
import android.util.Log;
import java.io.File;
import java.util.ArrayList;
import java.util.Collections;
import java.util.Comparator;
import java.util.List;
import java.util.Locale;
import org.json.JSONArray;
import org.json.JSONObject;

/**
 * Sanctioned Android Platform SDK device & installed applications inspector.
 * Uses official PackageManager (QUERY_ALL_PACKAGES), ActivityManager, StatFs,
 * and Build APIs without bypassing OS sandbox boundaries.
 */
public final class DeviceInspector {
    private static final String TAG = "SingularityDevice";
    private static final long CACHE_TTL_MS = 45_000L;

    private static final Object CACHE_LOCK = new Object();
    private static List<AppRecord> cachedApps;
    private static long cacheTimestampMs;

    private DeviceInspector() {}

    private static final class AppRecord {
        String name;
        String packageName;
        String versionName;
        long versionCode;
        boolean isSystem;
        boolean isUpdatedSystem;
        boolean enabled;
        String apkPath;
        String[] splitApkPaths;
        long apkSizeBytes;
        int targetSdk;
        int minSdk;
        long firstInstallTime;
        long lastUpdateTime;
        String dataDir;
        String nativeLibraryDir;
        int uid;
        String installerPackage;

        JSONObject toSummaryJson() {
            JSONObject obj = new JSONObject();
            try {
                obj.put("name", name != null ? name : packageName);
                obj.put("package_name", packageName);
                obj.put("version_name", versionName != null ? versionName : "");
                obj.put("version_code", versionCode);
                obj.put("is_system", isSystem);
                obj.put("is_updated_system", isUpdatedSystem);
                obj.put("enabled", enabled);
                obj.put("apk_path", apkPath != null ? apkPath : "");
                obj.put("apk_size_bytes", apkSizeBytes);
                obj.put("target_sdk", targetSdk);
                obj.put("min_sdk", minSdk);
                obj.put("first_install_time", firstInstallTime);
                obj.put("last_update_time", lastUpdateTime);
                obj.put("data_dir", dataDir != null ? dataDir : "");
                obj.put("native_lib_dir", nativeLibraryDir != null ? nativeLibraryDir : "");
                obj.put("uid", uid);
                obj.put("installer", installerPackage != null ? installerPackage : "");
                JSONArray splits = new JSONArray();
                if (splitApkPaths != null) {
                    for (String sp : splitApkPaths) {
                        if (sp != null && !sp.isEmpty()) {
                            splits.put(sp);
                        }
                    }
                }
                obj.put("split_apk_paths", splits);
            } catch (Throwable ignored) {
            }
            return obj;
        }
    }

    public static String listInstalledAppsJson(
            Context context,
            boolean includeSystem,
            boolean forceRefresh
    ) {
        try {
            List<AppRecord> all = loadAllApps(context.getApplicationContext(), forceRefresh);
            JSONArray out = new JSONArray();
            for (AppRecord rec : all) {
                if (!includeSystem && rec.isSystem && !rec.isUpdatedSystem) {
                    continue;
                }
                out.put(rec.toSummaryJson());
            }
            JSONObject envelope = new JSONObject();
            envelope.put("ok", true);
            envelope.put("total_installed", all.size());
            envelope.put("count", out.length());
            envelope.put("include_system", includeSystem);
            envelope.put("apps", out);
            return envelope.toString();
        } catch (Throwable err) {
            Log.w(TAG, "Failed to list installed apps: " + err.getMessage(), err);
            JSONObject fail = new JSONObject();
            try {
                fail.put("ok", false);
                fail.put("message", err.getMessage() != null ? err.getMessage() : "Unable to query packages");
                fail.put("apps", new JSONArray());
            } catch (Throwable ignored) {
            }
            return fail.toString();
        }
    }

    @SuppressWarnings("deprecation")
    public static String getAppDetailsJson(Context context, String packageName) {
        JSONObject out = new JSONObject();
        try {
            if (packageName == null || packageName.trim().isEmpty()) {
                out.put("ok", false);
                out.put("message", "Package name is empty");
                return out.toString();
            }
            String pkg = packageName.trim();
            PackageManager pm = context.getApplicationContext().getPackageManager();
            int flags = PackageManager.GET_PERMISSIONS
                    | PackageManager.GET_ACTIVITIES
                    | PackageManager.GET_SERVICES
                    | PackageManager.GET_RECEIVERS
                    | PackageManager.GET_PROVIDERS;
            PackageInfo info;
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                info = pm.getPackageInfo(pkg, PackageManager.PackageInfoFlags.of(flags));
            } else {
                info = pm.getPackageInfo(pkg, flags);
            }
            AppRecord rec = toAppRecord(pm, info);
            JSONObject appObj = rec.toSummaryJson();

            JSONArray perms = new JSONArray();
            if (info.requestedPermissions != null) {
                for (String p : info.requestedPermissions) {
                    if (p != null) {
                        perms.put(p);
                    }
                }
            }
            appObj.put("permissions", perms);
            appObj.put("permissions_count", perms.length());
            appObj.put("activities_count", info.activities != null ? info.activities.length : 0);
            appObj.put("services_count", info.services != null ? info.services.length : 0);
            appObj.put("receivers_count", info.receivers != null ? info.receivers.length : 0);
            appObj.put("providers_count", info.providers != null ? info.providers.length : 0);

            File apkFile = (rec.apkPath != null && !rec.apkPath.isEmpty()) ? new File(rec.apkPath) : null;
            appObj.put("apk_readable", apkFile != null && apkFile.isFile() && apkFile.canRead());

            out.put("ok", true);
            out.put("app", appObj);
        } catch (Throwable err) {
            try {
                out.put("ok", false);
                out.put("message", err.getMessage() != null ? err.getMessage() : "Package not found");
            } catch (Throwable ignored) {
            }
        }
        return out.toString();
    }

    public static String getDeviceOverviewJson(Context context) {
        JSONObject out = new JSONObject();
        try {
            Context appCtx = context.getApplicationContext();
            out.put("ok", true);
            out.put("manufacturer", Build.MANUFACTURER != null ? Build.MANUFACTURER : "");
            out.put("brand", Build.BRAND != null ? Build.BRAND : "");
            out.put("model", Build.MODEL != null ? Build.MODEL : "");
            out.put("device", Build.DEVICE != null ? Build.DEVICE : "");
            out.put("hardware", Build.HARDWARE != null ? Build.HARDWARE : "");
            out.put("android_release", Build.VERSION.RELEASE != null ? Build.VERSION.RELEASE : "");
            out.put("sdk_int", Build.VERSION.SDK_INT);
            out.put("security_patch", Build.VERSION.SECURITY_PATCH != null ? Build.VERSION.SECURITY_PATCH : "");
            out.put("all_files_access", StorageHelper.hasAllFilesAccess(appCtx));
            out.put("can_install_apks", Build.VERSION.SDK_INT < Build.VERSION_CODES.O
                    || appCtx.getPackageManager().canRequestPackageInstalls());

            JSONArray abis = new JSONArray();
            if (Build.SUPPORTED_ABIS != null) {
                for (String abi : Build.SUPPORTED_ABIS) {
                    abis.put(abi);
                }
            }
            out.put("abis", abis);

            ActivityManager am = (ActivityManager) appCtx.getSystemService(Context.ACTIVITY_SERVICE);
            if (am != null) {
                ActivityManager.MemoryInfo mi = new ActivityManager.MemoryInfo();
                am.getMemoryInfo(mi);
                out.put("ram_total_bytes", mi.totalMem);
                out.put("ram_avail_bytes", mi.availMem);
            }

            File extRoot = Environment.getExternalStorageDirectory();
            if (extRoot != null && extRoot.exists()) {
                try {
                    StatFs stat = new StatFs(extRoot.getAbsolutePath());
                    out.put("storage_path", extRoot.getAbsolutePath());
                    out.put("storage_total_bytes", stat.getTotalBytes());
                    out.put("storage_avail_bytes", stat.getAvailableBytes());
                } catch (Throwable ignored) {
                }
            }

            JSONArray volumes = new JSONArray();
            File storageDir = new File("/storage");
            File[] children = storageDir.listFiles();
            if (children != null) {
                for (File child : children) {
                    if (!child.isDirectory()) {
                        continue;
                    }
                    String name = child.getName();
                    if ("self".equals(name)) {
                        continue;
                    }
                    File target = "emulated".equals(name) ? new File(child, "0") : child;
                    if (target.isDirectory() && target.canRead()) {
                        JSONObject vol = new JSONObject();
                        vol.put("name", "emulated".equals(name) ? "Internal Storage" : name);
                        vol.put("path", target.getAbsolutePath());
                        try {
                            StatFs st = new StatFs(target.getAbsolutePath());
                            vol.put("total_bytes", st.getTotalBytes());
                            vol.put("avail_bytes", st.getAvailableBytes());
                        } catch (Throwable ignored) {
                        }
                        volumes.put(vol);
                    }
                }
            }
            out.put("storage_volumes", volumes);
        } catch (Throwable err) {
            try {
                out.put("ok", false);
                out.put("message", err.getMessage() != null ? err.getMessage() : "Unable to read device info");
            } catch (Throwable ignored) {
            }
        }
        return out.toString();
    }

    @SuppressWarnings("deprecation")
    private static List<AppRecord> loadAllApps(Context appContext, boolean forceRefresh) {
        long now = System.currentTimeMillis();
        synchronized (CACHE_LOCK) {
            if (!forceRefresh && cachedApps != null && (now - cacheTimestampMs) < CACHE_TTL_MS) {
                return cachedApps;
            }
        }

        PackageManager pm = appContext.getPackageManager();
        List<PackageInfo> packages;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            packages = pm.getInstalledPackages(PackageManager.PackageInfoFlags.of(0));
        } else {
            packages = pm.getInstalledPackages(0);
        }

        List<AppRecord> records = new ArrayList<>(packages.size());
        for (PackageInfo pkgInfo : packages) {
            if (pkgInfo == null || pkgInfo.packageName == null) {
                continue;
            }
            records.add(toAppRecord(pm, pkgInfo));
        }

        Collections.sort(records, new Comparator<AppRecord>() {
            @Override
            public int compare(AppRecord a, AppRecord b) {
                boolean aUser = !a.isSystem || a.isUpdatedSystem;
                boolean bUser = !b.isSystem || b.isUpdatedSystem;
                if (aUser != bUser) {
                    return aUser ? -1 : 1;
                }
                String an = a.name != null ? a.name.toLowerCase(Locale.ROOT) : "";
                String bn = b.name != null ? b.name.toLowerCase(Locale.ROOT) : "";
                int cmp = an.compareTo(bn);
                if (cmp != 0) {
                    return cmp;
                }
                return a.packageName.compareTo(b.packageName);
            }
        });

        synchronized (CACHE_LOCK) {
            cachedApps = records;
            cacheTimestampMs = System.currentTimeMillis();
        }
        return records;
    }

    @SuppressWarnings("deprecation")
    private static AppRecord toAppRecord(PackageManager pm, PackageInfo pkgInfo) {
        AppRecord rec = new AppRecord();
        rec.packageName = pkgInfo.packageName;
        rec.versionName = pkgInfo.versionName != null ? pkgInfo.versionName : "";
        rec.versionCode = Build.VERSION.SDK_INT >= Build.VERSION_CODES.P
                ? pkgInfo.getLongVersionCode()
                : pkgInfo.versionCode;
        rec.firstInstallTime = pkgInfo.firstInstallTime;
        rec.lastUpdateTime = pkgInfo.lastUpdateTime;

        ApplicationInfo ai = pkgInfo.applicationInfo;
        if (ai != null) {
            CharSequence label = null;
            try {
                label = pm.getApplicationLabel(ai);
            } catch (Throwable ignored) {
            }
            rec.name = (label != null && label.length() > 0) ? label.toString() : pkgInfo.packageName;
            rec.isSystem = (ai.flags & ApplicationInfo.FLAG_SYSTEM) != 0;
            rec.isUpdatedSystem = (ai.flags & ApplicationInfo.FLAG_UPDATED_SYSTEM_APP) != 0;
            rec.enabled = ai.enabled;
            rec.apkPath = ai.publicSourceDir != null ? ai.publicSourceDir : ai.sourceDir;
            rec.splitApkPaths = ai.splitPublicSourceDirs != null ? ai.splitPublicSourceDirs : ai.splitSourceDirs;
            rec.targetSdk = ai.targetSdkVersion;
            rec.minSdk = ai.minSdkVersion;
            rec.dataDir = ai.dataDir;
            rec.nativeLibraryDir = ai.nativeLibraryDir;
            rec.uid = ai.uid;

            long totalSize = 0L;
            if (rec.apkPath != null) {
                File f = new File(rec.apkPath);
                if (f.isFile()) {
                    totalSize += f.length();
                }
            }
            if (rec.splitApkPaths != null) {
                for (String sp : rec.splitApkPaths) {
                    if (sp != null) {
                        File sf = new File(sp);
                        if (sf.isFile()) {
                            totalSize += sf.length();
                        }
                    }
                }
            }
            rec.apkSizeBytes = totalSize;
        } else {
            rec.name = pkgInfo.packageName;
        }

        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                InstallSourceInfo src = pm.getInstallSourceInfo(pkgInfo.packageName);
                rec.installerPackage = src != null ? src.getInstallingPackageName() : "";
            } else {
                String inst = pm.getInstallerPackageName(pkgInfo.packageName);
                rec.installerPackage = inst != null ? inst : "";
            }
        } catch (Throwable ignored) {
            rec.installerPackage = "";
        }

        return rec;
    }
}
