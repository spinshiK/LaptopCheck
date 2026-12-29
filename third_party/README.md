# Сторонние компоненты

`LaptopCheck` распространяется под лицензией MIT (см. [`LICENSE`](../LICENSE)).
В полный портативный архив для флешки входят необходимые для части проверок
сторонние программы. Они не изменялись и распространяются на условиях их
собственных лицензий. Тексты лицензий лежат в [`third_party/licenses`](licenses),
а в ZIP-комплекте — в папке `docs\`.

## Состав комплекта

| Компонент | Версия | Назначение | Лицензия | Исходный код / условия |
|---|---|---|---|---|
| FurMark 2 (`FurMark_GUI.exe`, `furmark.exe`) | 2.11.0.4 win64 | Стресс-тест GPU | Проприетарная, EULA Geeks3D | [Geeks3D FurMark](https://www.geeks3d.com/furmark/), [EULA](licenses/FurMark-EULA.txt) |
| LibreHardwareMonitor | 0.9.4 (net472) | Датчики температуры/частот/мощности через WMI | MPL-2.0 | [исходники v0.9.4](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/tree/v0.9.4), [лицензия](licenses/LibreHardwareMonitor-MPL-2.0.txt) |
| smartmontools (`smartctl.exe`) | 7.5 (2025-04-30) | S.M.A.R.T. накопителей | GPL-2.0 | [исходники RELEASE_7_5](https://github.com/smartmontools/smartmontools/tree/RELEASE_7_5), [условия](licenses/smartmontools-GPL-2.0.txt) |
| memtest_vulkan | 0.5.0 | Проверка видеопамяти через Vulkan | zlib | [исходники v0.5.0](https://github.com/GpuZelenograd/memtest_vulkan/tree/v0.5.0), [лицензия](licenses/memtest_vulkan-zlib.txt) |

## Контрольные суммы бинарников из портативного архива

```text
b5db94e5082c042be44994b7a4fa8f7b5c8e713b2ab1c9a560d8f7a7995ea27d  smartctl.exe
60628b736e0a5e80b4ddd6f48653ba08f3ba4ea6bcea61bfb177671245cec6d5  FurMark/FurMark_GUI.exe
2a464765143ff2df577a71ea35304e3525791dbdb92ec4b40230710e73f213ab  FurMark/furmark.exe
05e6c7fc7887a1ced1e04602131034dcd9f42783acf0957accc0d9877b1e85be  LibreHardwareMonitor/LibreHardwareMonitor.exe
09e67704210762ae8d8ad70fe6d71275eefbe815cc2c0658cd5afc8e231d0df6  MemoryTests/memtest_vulkan.exe
```

Официальные архивы и их SHA-256:

- smartmontools 7.5: `smartmontools-7.5.win32-setup.exe`, SHA-256
  `896337fcc253220614cf8cdbd5cf2321c5aa326a37a04160a672a281e6104c70`;
- FurMark 2.11.0.4: `FurMark_2.11.0.4_win64.zip`, SHA-256
  `668ee78ff358ca164c43c86df84796ab48dd34e694b5c9904cd68cb7697f412f`;
- LibreHardwareMonitor 0.9.4: `LibreHardwareMonitor-net472.zip`, SHA-256
  `d2e397cc4d33d65c6493dff83b9335bc341a3af31caafceef83f717fdab37448`
  (закреплена 0.9.4 — последняя версия с WMI-провайдером);
- memtest_vulkan 0.5.0: `memtest_vulkan-v0.5.0.exe`, SHA-256
  `09e67704210762ae8d8ad70fe6d71275eefbe815cc2c0658cd5afc8e231d0df6`.

## Примечания

- `LaptopCheck` не аффилирован с Geeks3D, LibreHardwareMonitor, smartmontools
  или GpuZelenograd.
- Встроенные проверки CPU и RAM написаны на Rust и входят в исходники
  `LaptopCheck`; они не используют сторонний код.
- В исходном репозитории бинарники сторонних программ не хранятся — они
  прикреплены к GitHub Releases в составе портативного ZIP-комплекта.
- Для исходников smartmontools 7.5 (GPL-2.0) ссылка на соответствующую
  версию приведена в таблице; при распространении бинарника в ZIP-комплекте
  приложены текст GPL и сведения о версии/источнике.
