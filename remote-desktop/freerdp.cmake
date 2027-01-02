cmake_minimum_required(VERSION 3.21)

set(rev 61927fa6a2a2176434cf9135bb70a0081da05e48)
get_filename_component(target "${CMAKE_CURRENT_LIST_DIR}/../target" ABSOLUTE)
set(work "${target}/freerdp-build")
set(prefix "${target}/freerdp")
set(source "${work}/FreeRDP-${rev}")
file(MAKE_DIRECTORY "${work}")
if(NOT EXISTS "${source}/CMakeLists.txt")
    file(DOWNLOAD "https://codeload.github.com/FreeRDP/FreeRDP/tar.gz/${rev}"
         "${work}/freerdp.tar.gz" TLS_VERIFY ON
         EXPECTED_HASH SHA256=297a1b432c465da78bf90cf89d1c7172629b7d723605968004a6032c13a49935)
    file(ARCHIVE_EXTRACT INPUT "${work}/freerdp.tar.gz" DESTINATION "${work}")
endif()

set(options
    -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF -DCMAKE_INSTALL_LIBDIR=lib
    -DWITH_CLIENT=OFF -DWITH_CLIENT_COMMON=ON -DWITH_CLIENT_CHANNELS=ON
    -DWITH_SERVER=OFF -DWITH_SAMPLE=OFF -DWITH_WINPR_TOOLS=OFF -DWITH_MANPAGES=OFF
    -DWITH_FFMPEG=OFF -DWITH_SWSCALE=OFF -DWITH_CAIRO=OFF -DWITH_OPUS=OFF
    -DWITH_SOXR=OFF -DWITH_PULSE=OFF -DWITH_CUPS=OFF -DWITH_PKCS11=OFF
    -DWITH_FUSE=OFF -DWITH_X11=OFF -DWITH_WAYLAND=OFF -DWITH_URIPARSER=OFF
    -DWITH_CLIPRDR_FILE_APPLE=OFF -DWITH_CLIPRDR_FILE_WIN32=OFF
    -DWITH_JSONC_REQUIRED=ON -DWITH_AAD=ON -DWITH_SYSTEMD=OFF
    -DCHANNEL_URBDRC_CLIENT=ON -DCHANNEL_PRINTER_CLIENT=OFF -DCHANNEL_RDPECAM_CLIENT=OFF)

if(DEFINED ANDROID_ABI)
    set(work "${target}/android/${ANDROID_ABI}/rdp")
    set(prefix "${target}/android/${ANDROID_ABI}/deps/usr")
    include("${CMAKE_CURRENT_LIST_DIR}/android.cmake")
    list(APPEND options ${android_options} -DCMAKE_INTERPROCEDURAL_OPTIMIZATION=OFF
         "-DOPENSSL_ROOT_DIR=${prefix}"
         "-DCMAKE_FIND_ROOT_PATH=${prefix}" -DOPENSSL_USE_STATIC_LIBS=ON
         -DWITH_KRB5=OFF -DWITH_SMARTCARD_PCSC=OFF -DWITH_INTERNAL_MD4=ON
         -DWITH_INTERNAL_RC4=ON -DWITH_OPENSLES=ON -DWITH_AAUDIO=OFF
         -DWITH_ICU=OFF -DCHANNEL_URBDRC_CLIENT=OFF)
elseif(WIN32)
    file(TO_CMAKE_PATH "$ENV{VCPKG_ROOT}" vcpkg)
    set(deps "${vcpkg}/installed/x64-windows-static-md")
    find_path(usb_include libusb.h HINTS "${deps}/include" PATH_SUFFIXES libusb-1.0 REQUIRED)
    list(APPEND options -A x64 "-DCMAKE_TOOLCHAIN_FILE=${vcpkg}/scripts/buildsystems/vcpkg.cmake"
         -DVCPKG_TARGET_TRIPLET=x64-windows-static-md -DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreadedDLL
         -DWITH_KRB5=OFF -DOPENSSL_USE_STATIC_LIBS=ON -DWITH_WINMM=ON)
elseif(APPLE)
    execute_process(COMMAND brew --prefix openssl@3 OUTPUT_VARIABLE ssl
                    OUTPUT_STRIP_TRAILING_WHITESPACE COMMAND_ERROR_IS_FATAL ANY)
    foreach(dep krb5 json-c libusb)
        execute_process(COMMAND brew --prefix ${dep} OUTPUT_VARIABLE ${dep}
                        OUTPUT_STRIP_TRAILING_WHITESPACE COMMAND_ERROR_IS_FATAL ANY)
    endforeach()
    find_path(usb_include libusb.h HINTS "${libusb}/include" PATH_SUFFIXES libusb-1.0 REQUIRED)
    find_file(usb_archive libusb-1.0.a HINTS "${libusb}" PATH_SUFFIXES lib REQUIRED)
    list(APPEND options -DCMAKE_OSX_DEPLOYMENT_TARGET=11.0
         "-DOPENSSL_ROOT_DIR=${ssl}" -DOPENSSL_USE_STATIC_LIBS=ON
         -DWITH_INTERNAL_MD4=ON -DWITH_INTERNAL_RC4=ON
         "-DLIBUSB_1_LIBRARY=${usb_archive}" "-DLIBUSB_1_INCLUDE_DIR=${usb_include}"
         -DWITH_KRB5=ON "-DKRB5_ROOT_CONFIG=${krb5}/bin/krb5-config")
else()
    find_path(usb_include libusb.h PATHS /usr/include /usr/local/include PATH_SUFFIXES libusb-1.0 REQUIRED)
    list(APPEND options -DCMAKE_INTERPROCEDURAL_OPTIMIZATION=OFF
         -DWITH_KRB5=ON -DWITH_ALSA=ON -DWITH_SMARTCARD_PCSC=OFF)
endif()

execute_process(COMMAND "${CMAKE_COMMAND}" -S "${source}" -B "${work}/build"
                "-DCMAKE_INSTALL_PREFIX=${prefix}" ${options} COMMAND_ERROR_IS_FATAL ANY)
execute_process(COMMAND "${CMAKE_COMMAND}" --build "${work}/build" --config Release
                --target install --parallel 4 COMMAND_ERROR_IS_FATAL ANY)
if(DEFINED ANDROID_ABI)
    return()
endif()
file(COPY "${usb_include}/libusb.h"
          "${source}/channels/urbdrc/client/urbdrc_main.h"
          "${source}/channels/urbdrc/common/urbdrc_types.h"
          "${source}/channels/urbdrc/common/msusb.h"
     DESTINATION "${prefix}/include/urbdrc")
if(APPLE)
    file(COPY "${usb_archive}" "${ssl}/lib/libssl.a" "${ssl}/lib/libcrypto.a"
         "${json-c}/lib/libjson-c.a" DESTINATION "${prefix}/lib")
    foreach(lib krb5 k5crypto com_err)
        file(CREATE_LINK "${krb5}/lib/lib${lib}.dylib" "${prefix}/lib/lib${lib}.dylib" SYMBOLIC)
    endforeach()
elseif(WIN32)
    file(COPY "${deps}/lib/" DESTINATION "${prefix}/lib" FILES_MATCHING PATTERN "*.lib")
endif()
