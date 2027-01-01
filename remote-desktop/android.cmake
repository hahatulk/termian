set(deps "${target}/android")
set(android_options
    "-DCMAKE_TOOLCHAIN_FILE=$ENV{ANDROID_NDK_ROOT}/build/cmake/android.toolchain.cmake"
    "-DANDROID_ABI=${ANDROID_ABI}" -DANDROID_PLATFORM=android-26 -DANDROID_STL=c++_static
    -DCMAKE_POLICY_VERSION_MINIMUM=3.10)

function(download name url digest)
    if(NOT IS_DIRECTORY "${deps}/${name}")
        file(DOWNLOAD "${url}" "${deps}/${name}.tar.gz" TLS_VERIFY ON EXPECTED_HASH "SHA256=${digest}")
        file(ARCHIVE_EXTRACT INPUT "${deps}/${name}.tar.gz" DESTINATION "${deps}")
    endif()
endfunction()

if(NOT EXISTS "${prefix}/lib/libssl.a")
    download(openssl-3.5.10
        "https://github.com/openssl/openssl/releases/download/openssl-3.5.10/openssl-3.5.10.tar.gz"
        809c73022dfbda5dc7c6c6908cb838d59cbbace61c02f4e6b5cbf0b3c456ca03)
    if(ANDROID_ABI STREQUAL "arm64-v8a")
        set(ssl_target android-arm64)
    else()
        set(ssl_target android-x86_64)
    endif()
    set(ssl_build "${deps}/${ANDROID_ABI}/ssl")
    file(MAKE_DIRECTORY "${ssl_build}")
    execute_process(COMMAND perl "${deps}/openssl-3.5.10/Configure" "${ssl_target}"
        -D__ANDROID_API__=26 no-shared no-tests no-apps no-docs no-module no-engine --prefix=/usr --libdir=lib
        WORKING_DIRECTORY "${ssl_build}" COMMAND_ERROR_IS_FATAL ANY)
    execute_process(COMMAND make -s -j4 build_libs WORKING_DIRECTORY "${ssl_build}" COMMAND_ERROR_IS_FATAL ANY)
    execute_process(COMMAND make -s install_dev "DESTDIR=${deps}/${ANDROID_ABI}/deps"
        WORKING_DIRECTORY "${ssl_build}" COMMAND_ERROR_IS_FATAL ANY)
endif()

if(NOT EXISTS "${prefix}/lib/libjson-c.a")
    download(json-c-0.19
        "https://github.com/json-c/json-c/releases/download/json-c-0.19-20260627/json-c-0.19.tar.gz"
        37ad0249902e301bd9052bf712e511fcc6acff4ecaad4b5900aad9ce564e26de)
    set(json_build "${deps}/${ANDROID_ABI}/jsonc")
    execute_process(COMMAND "${CMAKE_COMMAND}" -S "${deps}/json-c-0.19" -B "${json_build}"
        ${android_options} -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_LIBDIR=lib
        "-DCMAKE_INSTALL_PREFIX=${prefix}" -DBUILD_SHARED_LIBS=OFF -DBUILD_TESTING=OFF -DBUILD_APPS=OFF
        COMMAND_ERROR_IS_FATAL ANY)
    execute_process(COMMAND "${CMAKE_COMMAND}" --build "${json_build}" --target install --parallel 4
        COMMAND_ERROR_IS_FATAL ANY)
endif()
