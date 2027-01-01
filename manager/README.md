# HyperServo 独立控制 App v3.0.2（正式版，versionCode=60，推荐搭配模块 v3.0.2）

> 包名 `com.hyperservo.app`，模块 id `hyperservo`。

使用与 `HyperServo` 模块 WebUI 完全一致的界面，直接通过 `su -c` 调用：
- `/data/adb/modules/hyperservo/bin/ctl.sh`

## 编译为 APK 的两种方式
1. **Android Studio**：直接打开本目录，点击 `Build -> Build Bundle(s) / APK(s) -> Build APK(s)`。
2. **GitHub Actions 云端自动编译（无需本地装环境）**：将本目录上传到 GitHub 仓库，进入 `Actions` 运行 `Build APK`，即可直接下载 `app-debug.apk`。
