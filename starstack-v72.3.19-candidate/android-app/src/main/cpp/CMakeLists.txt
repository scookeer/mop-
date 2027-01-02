cmake_minimum_required(VERSION 3.18)
project(skyseg_ncnn LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

if(NOT DEFINED ncnn_DIR AND DEFINED NCNN_DIR AND NOT NCNN_DIR STREQUAL "")
    set(ncnn_DIR "${NCNN_DIR}")
endif()

find_package(ncnn REQUIRED)

add_library(skyseg_ncnn SHARED skyseg_jni.cpp)

# Tencent ncnn-20241226-android-vulkan layout: <abi>/lib/cmake/ncnn -> <abi>/include/ncnn/net.h
set(_NCNN_INC_CANDIDATE "${ncnn_DIR}/../../../include")
if(EXISTS "${_NCNN_INC_CANDIDATE}/ncnn/net.h")
    target_include_directories(skyseg_ncnn PRIVATE "${_NCNN_INC_CANDIDATE}")
endif()
if(DEFINED ncnn_INCLUDE_DIRS)
    target_include_directories(skyseg_ncnn PRIVATE ${ncnn_INCLUDE_DIRS})
endif()

target_link_libraries(skyseg_ncnn PRIVATE ncnn log)

# 16KB 页设备 (小米 17 等): LOAD 段按 16KB 对齐, 否则系统拒绝加载 .so。
# 未在真机/NDK 构建验证, 合入后编包需查 readelf LOAD p_align=0x4000。
target_link_options(skyseg_ncnn PRIVATE "-Wl,-z,max-page-size=16384")
