cmake_minimum_required(VERSION 3.16)
project(rbaloo-search LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)
# Avoid copy relocations / direct extern data accesses so binaries built on one
# distro (e.g. Ubuntu CI) load against Qt6 libraries built with
# -fno-direct-extern-access (Arch/Manjaro).
set(CMAKE_POSITION_INDEPENDENT_CODE ON)

find_package(Qt6 REQUIRED COMPONENTS Widgets)

add_executable(rbaloo-search main.cpp)
target_link_libraries(rbaloo-search PRIVATE Qt6::Widgets)
if(CMAKE_SYSTEM_PROCESSOR MATCHES "x86_64|AMD64")
    target_compile_options(rbaloo-search PRIVATE "-mno-direct-extern-access")
endif()
target_link_options(rbaloo-search PRIVATE "-Wl,-z,nocopyreloc")
install(TARGETS rbaloo-search RUNTIME DESTINATION bin)
